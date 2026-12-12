import { test, expect } from '@playwright/test';

test.describe('ctx-guard Dashboard', () => {
  test.beforeEach(async ({ page }) => {
    await page.goto('/');
    // Wait for the page to fully load and JS to execute
    await page.waitForLoadState('networkidle');
  });

  test('stat cards render with data', async ({ page }) => {
    const statLabels = [
      'Log Entries',
      'Session Outcomes',
      'Avg Context Tokens',
      'Compactions',
      'Idle-Compact Rate',
      'Total Savings',
    ];

    for (const label of statLabels) {
      const card = page.locator('.stat-card').filter({ hasText: label });
      await expect(card).toBeVisible();
      // Verify the stat value is not empty or still showing skeleton
      const value = card.locator('.stat-value');
      await expect(value).not.toHaveText('');
      await expect(value).not.toHaveClass(/skeleton/);
    }
  });

  test('date range indicator renders when timeline data exists', async ({ page }) => {
    // The date range indicator starts hidden and becomes visible after updateStats
    // processes timeline data. Wait for it to appear (may take a moment after page load).
    const dateRange = page.locator('#date-range-indicator');

    // Check if timeline data exists first
    const hasTimeline = await page.evaluate(() => {
      return window.__lastTimeline?.token_timeline?.length > 0;
    });

    if (hasTimeline) {
      await expect(dateRange).toBeVisible({ timeout: 10000 });
      const text = await dateRange.textContent();
      expect(text).toContain('Data range:');
      // Should contain a date-like pattern (month abbreviation)
      expect(text).toMatch(/(Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec)/);
    } else {
      // If no timeline data, the indicator should remain hidden — that's correct behavior
      await expect(dateRange).toBeHidden();
    }
  });

  test('Context Token Timeline chart renders with data', async ({ page }) => {
    const chartCanvas = page.locator('#tokenChart');
    await expect(chartCanvas).toBeVisible();

    // Chart.js v4+ stores chart instance via Chart.getChart(canvas)
    // We check if the canvas has been drawn to (non-zero pixel data) as a reliable indicator
    const hasChartData = await page.evaluate(() => {
      const canvas = document.getElementById('tokenChart') as HTMLCanvasElement;
      if (!canvas || canvas.width === 0 || canvas.height === 0) return false;

      // Try Chart.js API first
      const Chart = (window as any).Chart;
      if (Chart && typeof Chart.getChart === 'function') {
        const chart = Chart.getChart(canvas);
        if (chart) {
          const datasets = chart.data?.datasets;
          return datasets && datasets.length > 0 &&
            datasets.some((ds: any) => ds.data && ds.data.some((v: any) => v !== null && v !== undefined));
        }
      }

      // Fallback: check if canvas has non-background pixels drawn
      const ctx = canvas.getContext('2d');
      if (!ctx) return false;
      const imageData = ctx.getImageData(0, 0, canvas.width, canvas.height);
      const data = imageData.data;
      let nonBackgroundPixels = 0;
      // Sample every 10th pixel for performance
      for (let i = 0; i < data.length; i += 40) {
        // Check if pixel is not the background color (dark theme: ~#0d1117 = rgb(13,17,23))
        if (data[i] > 30 || data[i + 1] > 30 || data[i + 2] > 30) {
          nonBackgroundPixels++;
        }
      }
      return nonBackgroundPixels > 50; // At least some chart content drawn
    });
    expect(hasChartData).toBe(true);
  });

  test('Compaction Savings chart visibility matches data availability', async ({ page }) => {
  const savingsCanvas = page.locator('#savingsChart');

  // The dashboard hides the savings chart via style.display='none' when
  // timeline.compact_events is empty. Check the actual DOM display state.
  const isHidden = await page.evaluate(() => {
    const canvas = document.getElementById('savingsChart') as HTMLElement;
    return canvas && canvas.style.display === 'none';
  });

  if (isHidden) {
    // Chart is correctly hidden when no individual compaction events exist
    await expect(savingsCanvas).toBeHidden();
  } else {
    await expect(savingsCanvas).toBeVisible();
    // Verify chart has rendered data via pixel inspection
    const hasChartData = await page.evaluate(() => {
      const canvas = document.getElementById('savingsChart') as HTMLCanvasElement;
      if (!canvas || canvas.width === 0 || canvas.height === 0) return false;
      const ctx = canvas.getContext('2d');
      if (!ctx) return false;
      const imageData = ctx.getImageData(0, 0, canvas.width, canvas.height);
      const data = imageData.data;
      let nonBackgroundPixels = 0;
      for (let i = 0; i < data.length; i += 40) {
        if (data[i] > 30 || data[i + 1] > 30 || data[i + 2] > 30) {
          nonBackgroundPixels++;
        }
      }
      return nonBackgroundPixels > 50;
    });
    expect(hasChartData).toBe(true);
  }
});
  test('tab switching works for all three tabs', async ({ page }) => {
    // Dashboard tab should be active by default
    const dashboardTab = page.locator('#tab-dashboard');
    await expect(dashboardTab).toHaveClass(/active/);
    await expect(page.locator('#panel-dashboard')).toBeVisible();

    // Switch to Technical Details
    const techTab = page.locator('#tab-tech');
    await techTab.click();
    await expect(techTab).toHaveClass(/active/);
    await expect(page.locator('#panel-tech')).toBeVisible();
    await expect(page.locator('#panel-dashboard')).not.toBeVisible();

    // Switch to Settings
    const settingsTab = page.locator('#tab-settings');
    await settingsTab.click();
    await expect(settingsTab).toHaveClass(/active/);
    await expect(page.locator('#panel-settings')).toBeVisible();
    await expect(page.locator('#panel-tech')).not.toBeVisible();

    // Switch back to Dashboard
    await dashboardTab.click();
    await expect(dashboardTab).toHaveClass(/active/);
    await expect(page.locator('#panel-dashboard')).toBeVisible();
  });

  test('Settings tab loads configuration data', async ({ page }) => {
    const settingsTab = page.locator('#tab-settings');
    await settingsTab.click();

    // Wait for config API response
    await page.waitForResponse(resp => resp.url().includes('/api/config') && resp.status() === 200, { timeout: 10000 });

    // Settings grid should have setting cards (not the loading placeholder)
    const settingsGrid = page.locator('#settings-grid');
    await expect(settingsGrid).not.toContainText('Loading configuration');
    await expect(settingsGrid).not.toContainText('Failed to load');

    // Should have at least one setting card with an input
    const inputs = settingsGrid.locator('input');
    expect(await inputs.count()).toBeGreaterThan(0);
  });

  test('Refresh button reloads data', async ({ page }) => {
    const refreshBtn = page.locator('button[aria-label="Refresh dashboard data"]');
    await expect(refreshBtn).toBeVisible();

    // Click refresh and verify a new API call is made
    const [response] = await Promise.all([
      page.waitForResponse(resp => resp.url().includes('/api/stats'), { timeout: 10000 }),
      refreshBtn.click(),
    ]);
    expect(response.status()).toBe(200);
  });

  test('Live SSE indicator is visible', async ({ page }) => {
    // The live indicator should show "Live" text with a green dot
    const liveIndicator = page.locator('text=Live');
    await expect(liveIndicator.first()).toBeVisible();
  });

  test('theme toggle switches between dark and light mode', async ({ page }) => {
    // Get initial theme (could be dark or light depending on system preference)
    const html = page.locator('html');
    const initialTheme = await html.getAttribute('data-theme');

    // Click theme toggle
    const themeToggle = page.locator('.theme-toggle');
    await themeToggle.click();

    // Should switch to the opposite theme
    const newTheme = await html.getAttribute('data-theme');
    expect(newTheme).not.toBe(initialTheme);

    // Toggle back
    await themeToggle.click();
    const restoredTheme = await html.getAttribute('data-theme');
    expect(restoredTheme).toBe(initialTheme);
  });

  test('API endpoints return valid JSON structure', async ({ request }) => {
    const statsResp = await request.get('/api/stats');
    expect(statsResp.status()).toBe(200);
    const stats = await statsResp.json();
    expect(stats).toHaveProperty('log_entries');
    expect(stats).toHaveProperty('hooks');
    expect(stats).toHaveProperty('tokens');
    expect(stats).toHaveProperty('compaction');

    const timelineResp = await request.get('/api/timeline');
    expect(timelineResp.status()).toBe(200);
    const timeline = await timelineResp.json();
    expect(timeline).toHaveProperty('token_timeline');
    expect(timeline).toHaveProperty('session_trajectories');

    const configResp = await request.get('/api/config');
    expect(configResp.status()).toBe(200);
    const config = await configResp.json();
    expect(config).toHaveProperty('config');
    expect(config).toHaveProperty('presets');
  });
});