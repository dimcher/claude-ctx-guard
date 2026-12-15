import { test, expect, type Page, type Route } from '@playwright/test';

const PRESETS = {
  conservative: { idle_compact_tokens: 80000, idle_compact_ceiling: 150000, idle_compact_cache_ratio: 0.9, idle_compact_wait: 600 },
  balanced: { idle_compact_tokens: 60000, idle_compact_ceiling: 120000, idle_compact_cache_ratio: 0.85, idle_compact_wait: 300 },
  aggressive: { idle_compact_tokens: 40000, idle_compact_ceiling: 80000, idle_compact_cache_ratio: 0.75, idle_compact_wait: 120 },
};

const BOUNDS: Record<string, { min: number; max: number }> = {
  idle_compact_tokens: { min: 10000, max: 200000 },
  idle_compact_ceiling: { min: 20000, max: 500000 },
  idle_compact_cache_ratio: { min: 0, max: 1 },
  idle_compact_wait: { min: 30, max: 3600 },
};

type Values = Record<string, number>;

function configReply(values: Values) {
  const config = Object.fromEntries(
    Object.entries(values).map(([key, value]) => [
      key,
      { value, default: PRESETS.balanced[key as keyof Values], source: 'config.json', ...BOUNDS[key] },
    ]),
  );
  return { config, presets: PRESETS, config_path: '/tmp/config.json' };
}

async function serveConfig(page: Page, initial: Values): Promise<{ saved: Values[] }> {
  let current = { ...initial };
  const saved: Values[] = [];
  await page.route('**/api/config', async (route: Route) => {
    if (route.request().method() === 'POST') {
      const body = route.request().postDataJSON() as Values;
      saved.push(body);
      current = { ...current, ...body };
      await route.fulfill({ json: { status: 'ok', updated: Object.keys(body) } });
      return;
    }
    await route.fulfill({ json: configReply(current) });
  });
  return { saved };
}

async function openSettings(page: Page): Promise<void> {
  await page.goto('/');
  await page.locator('#tab-settings').click();
  await expect(page.locator('#setting-idle_compact_wait')).toBeVisible();
}

async function expectSelected(page: Page, name: string | null): Promise<void> {
  for (const preset of Object.keys(PRESETS)) {
    const button = page.locator(`.preset-btn[data-arg="${preset}"]`);
    const pressed = preset === name;
    await expect(button).toHaveAttribute('aria-pressed', String(pressed));
    if (pressed) await expect(button).toHaveClass(/active/);
    else await expect(button).not.toHaveClass(/active/);
  }
}

test.describe('Settings presets', () => {
  test('saved values equal to Balanced show Balanced selected on load', async ({ page }) => {
    await serveConfig(page, PRESETS.balanced);
    await openSettings(page);
    await expectSelected(page, 'balanced');
  });

  test('values that match no preset show nothing selected on load', async ({ page }) => {
    await serveConfig(page, { ...PRESETS.balanced, idle_compact_wait: 301 });
    await openSettings(page);
    await expectSelected(page, null);
  });

  test('clicking a preset selects it, and editing a field clears the selection', async ({ page }) => {
    await serveConfig(page, PRESETS.balanced);
    await openSettings(page);
    await page.locator('.preset-btn[data-arg="aggressive"]').click();
    await expectSelected(page, 'aggressive');
    await page.locator('#setting-idle_compact_wait').fill('121');
    await expectSelected(page, null);
  });

  test('typing a preset value back selects that preset again', async ({ page }) => {
    await serveConfig(page, { ...PRESETS.balanced, idle_compact_wait: 301 });
    await openSettings(page);
    await page.locator('#setting-idle_compact_wait').fill('300');
    await expectSelected(page, 'balanced');
  });

  test('an out-of-range value selects nothing', async ({ page }) => {
    await serveConfig(page, PRESETS.balanced);
    await openSettings(page);
    await page.locator('#setting-idle_compact_wait').fill('5');
    await expectSelected(page, null);
  });

  test('after saving a preset the fields stay and the preset stays selected', async ({ page }) => {
    const server = await serveConfig(page, PRESETS.balanced);
    await openSettings(page);
    await page.locator('.preset-btn[data-arg="conservative"]').click();
    await page.locator('#save-settings-btn').click();
    await expect(page.locator('#settings-feedback')).toContainText('saved');
    expect(server.saved).toEqual([PRESETS.conservative]);
    await expect(page.locator('#setting-idle_compact_wait')).toHaveValue('600');
    await expectSelected(page, 'conservative');
  });
});
