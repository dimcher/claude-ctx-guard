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

  // ── PR #81: Dynamic header stats ──────────────────────────────
  test('header date range and total savings spans are populated dynamically', async ({ page }) => {
    const headerRange = page.locator('#header-date-range');
    const headerSavings = page.locator('#header-total-savings');

    // Wait for SSE/poll to populate the spans (they start empty)
    await expect(headerSavings).not.toHaveText('', { timeout: 15000 });

    // Total savings should contain "Total Savings:" prefix and a formatted number with "tokens"
    const savingsText = await headerSavings.textContent();
    expect(savingsText).toContain('Total Savings:');
    expect(savingsText).toContain('tokens');
    // Should contain at least one digit (formatted number like "0", "1.2k", "3.4M")
    expect(savingsText).toMatch(/\d/);

    // Date range may be empty if no timeline data exists; if populated, verify format
    const rangeText = await headerRange.textContent();
    if (rangeText && rangeText.trim().length > 0) {
      // Should contain a month abbreviation and a time-like pattern (HH:MM or H:MM AM/PM)
      expect(rangeText).toMatch(/(Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec)/);
      expect(rangeText).toMatch(/\d{1,2}:\d{2}/);
      // Should contain an em-dash separator between from and to dates
      expect(rangeText).toContain('—');
    }
  });

  // ── PR #81: Per-session chart datasets ────────────────────────
  test('token chart renders per-session datasets when session_trajectories exist', async ({ page }) => {
    // Check if session trajectories data is available
    const hasTrajectories = await page.evaluate(() => {
      return window.__lastTimeline?.session_trajectories
        && Object.keys(window.__lastTimeline.session_trajectories).length > 0;
    });

    if (!hasTrajectories) {
      // When no trajectories, fallback aggregate "Context Tokens" line should appear
      const chartInfo = await page.evaluate(() => {
        const canvas = document.getElementById('tokenChart') as HTMLCanvasElement;
        if (!canvas) return null;
        const Chart = (window as any).Chart;
        if (!Chart || typeof Chart.getChart !== 'function') return null;
        const chart = Chart.getChart(canvas);
        if (!chart) return null;
        return chart.data.datasets.map((ds: any) => ds.label);
      });
      if (chartInfo) {
        expect(chartInfo).toContain('Context Tokens');
      }
      return;
    }

    // With trajectories: each session should produce a dataset labeled with session_labels[sid] or sid
    const datasetLabels = await page.evaluate(() => {
      const canvas = document.getElementById('tokenChart') as HTMLCanvasElement;
      if (!canvas) return null;
      const Chart = (window as any).Chart;
      if (!Chart || typeof Chart.getChart !== 'function') return null;
      const chart = Chart.getChart(canvas);
      if (!chart) return null;
      return chart.data.datasets.map((ds: any) => ds.label);
    });

    expect(datasetLabels).not.toBeNull();
    // The aggregate "Context Tokens" fallback should NOT be present when sessions exist
    expect(datasetLabels).not.toContain('Context Tokens');

    // Verify dataset labels match session_labels from the API (or raw session IDs as fallback)
    const expectedLabels = await page.evaluate(() => {
      const timeline = window.__lastTimeline;
      if (!timeline?.session_trajectories) return [];
      const sessionLabels = timeline.session_labels || {};
      return Object.keys(timeline.session_trajectories).sort().map((sid: string) => sessionLabels[sid] || sid);
    });

    for (const label of expectedLabels) {
      expect(datasetLabels).toContain(label);
    }
  });

  // ── PR #81: Compaction marker alignment ───────────────────────
  test('compaction markers render as line dataset with null-filled data clamped to ceiling', async ({ page }) => {
    // Check if compaction events exist in the timeline
    const hasCompactions = await page.evaluate(() => {
      return window.__lastTimeline?.token_timeline?.some((p: any) => p.compacted);
    });

    if (!hasCompactions) {
      // No compaction events means no Compaction dataset — that's correct
      const compactionDataset = await page.evaluate(() => {
        const canvas = document.getElementById('tokenChart') as HTMLCanvasElement;
        if (!canvas) return null;
        const Chart = (window as any).Chart;
        if (!Chart || typeof Chart.getChart !== 'function') return null;
        const chart = Chart.getChart(canvas);
        if (!chart) return null;
        return chart.data.datasets.find((ds: any) => ds.label === 'Compaction') || null;
      });
      expect(compactionDataset).toBeNull();
      return;
    }

    // Compaction dataset should exist and be a line-type dataset (not scatter)
    const compactionInfo = await page.evaluate(() => {
      const canvas = document.getElementById('tokenChart') as HTMLCanvasElement;
      if (!canvas) return null;
      const Chart = (window as any).Chart;
      if (!Chart || typeof Chart.getChart !== 'function') return null;
      const chart = Chart.getChart(canvas);
      if (!chart) return null;
      const ds = chart.data.datasets.find((d: any) => d.label === 'Compaction');
      if (!ds) return null;
      const ceiling = window.__lastStats?.thresholds?.ceiling;
      return {
        type: chart.config.type,
        dataLength: ds.data.length,
        nonNullValues: ds.data.filter((v: any) => v !== null),
        spanGaps: ds.spanGaps,
        pointStyle: ds.pointStyle,
        borderColor: ds.borderColor,
        backgroundColor: ds.backgroundColor,
        ceiling,
      };
    });

    expect(compactionInfo).not.toBeNull();
    // The overall chart type should be 'line' (not scatter)
    expect(compactionInfo!.type).toBe('line');
    // spanGaps should be false so null gaps are preserved
    expect(compactionInfo!.spanGaps).toBe(false);
    // Point style should be triangle for visual distinction
    expect(compactionInfo!.pointStyle).toBe('triangle');
    // Border and background should be transparent (markers only visible via points)
    expect(compactionInfo!.borderColor).toBe('transparent');
    expect(compactionInfo!.backgroundColor).toBe('transparent');
    // Data array should contain mostly nulls with some non-null values at compaction points
    expect(compactionInfo!.nonNullValues.length).toBeGreaterThan(0);
    expect(compactionInfo!.dataLength).toBeGreaterThan(compactionInfo!.nonNullValues.length);

    // Non-null values should be clamped to ceiling when ceiling is defined
    if (compactionInfo!.ceiling != null) {
      for (const val of compactionInfo!.nonNullValues) {
        expect(val).toBeLessThanOrEqual(compactionInfo!.ceiling);
      }
    }
  });

  // ── PR #81: Compaction tokens excluded from y-axis scale ──────
  test('y-axis suggestedMin/suggestedMax exclude compacted data points', async ({ page }) => {
    const hasCompactions = await page.evaluate(() => {
      return window.__lastTimeline?.token_timeline?.some((p: any) => p.compacted);
    });

    if (!hasCompactions) {
      // Without compaction events, this test is not applicable
      return;
    }

    const scaleInfo = await page.evaluate(() => {
      const canvas = document.getElementById('tokenChart') as HTMLCanvasElement;
      if (!canvas) return null;
      const Chart = (window as any).Chart;
      if (!Chart || typeof Chart.getChart !== 'function') return null;
      const chart = Chart.getChart(canvas);
      if (!chart) return null;
      const yScale = chart.options.scales?.y;
      const timeline = window.__lastTimeline;
      if (!timeline) return null;
      // Compute what the non-compacted token range should be
      const nonCompactedTokens = timeline.token_timeline
        .filter((p: any) => !p.compacted)
        .map((p: any) => p.tokens);
      return {
        suggestedMin: yScale?.suggestedMin,
        suggestedMax: yScale?.suggestedMax,
        nonCompactedMin: nonCompactedTokens.length ? Math.min(...nonCompactedTokens) : null,
        nonCompactedMax: nonCompactedTokens.length ? Math.max(...nonCompactedTokens) : null,
        ceiling: window.__lastStats?.thresholds?.ceiling,
      };
    });

    if (!scaleInfo || scaleInfo.nonCompactedMin == null) return;

    // suggestedMin should be derived from non-compacted data (with some padding below)
    // It should not exceed the non-compacted minimum
    expect(scaleInfo.suggestedMin).toBeLessThanOrEqual(scaleInfo.nonCompactedMin);
    expect(scaleInfo.suggestedMin).toBeGreaterThanOrEqual(0);

    // suggestedMax should accommodate the non-compacted max plus padding
    expect(scaleInfo.suggestedMax).toBeGreaterThanOrEqual(scaleInfo.nonCompactedMax);

    // If ceiling exists, suggestedMax should include it (ceiling + padding)
    if (scaleInfo.ceiling != null) {
      expect(scaleInfo.suggestedMax).toBeGreaterThanOrEqual(scaleInfo.ceiling);
    }
  });

  // ── PR #81: Cache-busting query param on script tag ──────────
  test('main script tag includes cache-busting version query parameter', async ({ page }) => {
    const scriptSrc = await page.evaluate(() => {
      const scripts = Array.from(document.querySelectorAll('script[src]'));
      const mainScript = scripts.find(s => s.getAttribute('src')?.includes('main.js'));
      return mainScript ? mainScript.getAttribute('src') : null;
    });

    expect(scriptSrc).not.toBeNull();
    expect(scriptSrc).toMatch(/\?v=\d+/);
    // Specifically verify the current version is v=3
    expect(scriptSrc).toContain('?v=3');
  });

  test('date filter buttons switch the active range and ask the server for that range', async ({ page }) => {
    const requestForThreeDays = page.waitForRequest((req) => req.url().includes('/api/live?days=3'));
    await page.locator('.date-filter-btn[data-days="3"]').click();
    await requestForThreeDays;
    await expect(page.locator('.date-filter-btn[data-days="3"]')).toHaveClass(/active/);

    const requestForAll = page.waitForRequest((req) => req.url().endsWith('/api/live'));
    await page.locator('.date-filter-btn[data-days="0"]').click();
    await requestForAll;
    await expect(page.locator('.date-filter-btn[data-days="0"]')).toHaveClass(/active/);
  });
});