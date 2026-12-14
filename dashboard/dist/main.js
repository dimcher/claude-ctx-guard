"use strict";
(() => {
  // src/main.ts
  var tokenChart = null;
  var savingsChart = null;
  var idleChart = null;
  var activityChart = null;
  var eventSource = null;
  var activityResolution = "hours";
  var currentDateFilterDays = 1;
  function setDateFilter(days) {
    currentDateFilterDays = days;
    document.querySelectorAll(".date-filter-btn").forEach((btn) => {
      btn.classList.toggle("active", Number(btn.dataset.days) === days);
    });
    if (window.__lastStats && window.__lastTimeline) {
      applyDateFilter(window.__lastStats, window.__lastTimeline);
    }
  }
  function deepCopy(value) {
    return JSON.parse(JSON.stringify(value));
  }
  function filterByDateRange(stats, timeline) {
    if (currentDateFilterDays === 0) return { stats, timeline };
    const cutoffMs = Date.now() - currentDateFilterDays * 24 * 60 * 60 * 1e3;
    const cutoffSec = Math.floor(cutoffMs / 1e3);
    const filteredTimeline = deepCopy(timeline);
    if (timeline.token_timeline) {
      filteredTimeline.token_timeline = timeline.token_timeline.filter(
        (p) => p.ts >= cutoffSec
      );
    }
    const filteredStats = deepCopy(stats);
    if (filteredTimeline.token_timeline && filteredTimeline.token_timeline.length > 0) {
      const tokens = filteredTimeline.token_timeline.map((p) => p.tokens);
      filteredStats.log_entries = filteredTimeline.token_timeline.length;
      filteredStats.tokens.avg = Math.round(tokens.reduce((a, b) => a + b, 0) / tokens.length);
      filteredStats.tokens.max = Math.max(...tokens);
    } else {
      filteredStats.log_entries = 0;
      filteredStats.session_outcomes = 0;
      filteredStats.tokens.avg = 0;
      filteredStats.tokens.max = 0;
      filteredStats.compaction.total_compacted = 0;
      filteredStats.compaction.avg_savings = 0;
      filteredStats.compaction.total_savings = 0;
      filteredStats.compaction.max_savings = 0;
      filteredStats.idle_compact.confirmation_rate = 0;
      filteredStats.idle_compact.confirmed = 0;
      filteredStats.idle_compact.sent = 0;
    }
    return { stats: filteredStats, timeline: filteredTimeline };
  }
  function applyDateFilter(rawStats, rawTimeline) {
    const { stats, timeline } = filterByDateRange(rawStats, rawTimeline);
    updateStats(stats, timeline);
    updateCharts(timeline, stats);
    if (stats.hooks) updateHookTable(stats.hooks);
  }
  function getPreferredTheme() {
    const stored = localStorage.getItem("ctx-guard-theme");
    if (stored) return stored;
    return window.matchMedia("(prefers-color-scheme: light)").matches ? "light" : "dark";
  }
  function applyTheme(theme) {
    document.documentElement.setAttribute("data-theme", theme);
    document.getElementById("theme-icon").textContent = theme === "dark" ? "\u2600\uFE0F" : "\u{1F319}";
    localStorage.setItem("ctx-guard-theme", theme);
    if (tokenChart) updateCharts(window.__lastTimeline, window.__lastStats);
  }
  function toggleTheme() {
    const current = document.documentElement.getAttribute("data-theme") || "dark";
    applyTheme(current === "dark" ? "light" : "dark");
  }
  applyTheme(getPreferredTheme());
  function formatNumber(n) {
    if (n == null || isNaN(n)) return "\u2014";
    if (n >= 1e6) return (n / 1e6).toFixed(1) + "M";
    if (n >= 1e3) return (n / 1e3).toFixed(1) + "k";
    return Math.round(n).toLocaleString();
  }
  function formatTime(ts) {
    if (!ts) return "";
    const d = new Date(ts * 1e3);
    return d.toLocaleDateString(void 0, { month: "short", day: "numeric" }) + " " + d.toLocaleTimeString(void 0, { hour: "2-digit", minute: "2-digit" });
  }
  function getChartColors() {
    const style = getComputedStyle(document.documentElement);
    return {
      text: style.getPropertyValue("--text-secondary").trim(),
      grid: style.getPropertyValue("--border").trim(),
      accent: style.getPropertyValue("--accent").trim(),
      green: style.getPropertyValue("--green").trim(),
      red: style.getPropertyValue("--red").trim(),
      orange: style.getPropertyValue("--orange").trim(),
      purple: style.getPropertyValue("--purple").trim()
    };
  }
  function setResolution(res) {
    activityResolution = res;
    document.getElementById("res-minutes").setAttribute("aria-pressed", String(res === "minutes"));
    document.getElementById("res-hours").setAttribute("aria-pressed", String(res === "hours"));
    document.getElementById("res-minutes").style.background = res === "minutes" ? "var(--accent-subtle)" : "";
    document.getElementById("res-minutes").style.borderColor = res === "minutes" ? "var(--accent)" : "";
    document.getElementById("res-hours").style.background = res === "hours" ? "var(--accent-subtle)" : "";
    document.getElementById("res-hours").style.borderColor = res === "hours" ? "var(--accent)" : "";
    if (window.__lastTimeline && window.__lastStats) {
      updateCharts(window.__lastTimeline, window.__lastStats);
    }
  }
  function connectSSE() {
    if (eventSource) eventSource.close();
    const statusDot = document.getElementById("status-dot");
    const statusText = document.getElementById("status-text");
    const errorBanner = document.getElementById("error-banner");
    statusDot.className = "status-dot";
    statusText.textContent = "Connecting\u2026";
    eventSource = new EventSource("/api/live");
    eventSource.onopen = () => {
      statusDot.className = "status-dot live";
      statusText.textContent = "Live \xB7 " + (/* @__PURE__ */ new Date()).toLocaleTimeString();
      errorBanner.classList.remove("visible");
    };
    eventSource.onmessage = (event) => {
      try {
        const data = JSON.parse(event.data);
        window.__lastStats = data.stats;
        window.__lastTimeline = data.timeline;
        window.__lastStats = data.stats;
        window.__lastTimeline = data.timeline;
        applyDateFilter(data.stats, data.timeline);
        statusText.textContent = "Live \xB7 " + (/* @__PURE__ */ new Date()).toLocaleTimeString();
      } catch (e) {
        console.error("SSE parse error:", e);
      }
    };
    eventSource.onerror = () => {
      statusDot.className = "status-dot error";
      statusText.textContent = "Reconnecting\u2026";
      if (eventSource.readyState === EventSource.CLOSED) {
        statusText.textContent = "Disconnected \u2014 using polling";
        fallbackToPolling();
      }
    };
  }
  var pollTimer = null;
  async function loadData() {
    const statusDot = document.getElementById("status-dot");
    const statusText = document.getElementById("status-text");
    const errorBanner = document.getElementById("error-banner");
    statusDot.className = "status-dot";
    statusText.textContent = "Loading\u2026";
    errorBanner.classList.remove("visible");
    try {
      const [statsRes, timelineRes] = await Promise.all([
        fetch("/api/stats", { signal: AbortSignal.timeout(1e4) }),
        fetch("/api/timeline", { signal: AbortSignal.timeout(1e4) })
      ]);
      if (!statsRes.ok || !timelineRes.ok) throw new Error(`HTTP ${statsRes.status}/${timelineRes.status}`);
      const stats = await statsRes.json();
      const timeline = await timelineRes.json();
      window.__lastStats = stats;
      window.__lastTimeline = timeline;
      applyDateFilter(stats, timeline);
      statusDot.className = "status-dot live";
      statusText.textContent = "Live \xB7 " + (/* @__PURE__ */ new Date()).toLocaleTimeString();
      errorBanner.classList.remove("visible");
    } catch (e) {
      statusDot.className = "status-dot error";
      statusText.textContent = "Error";
      document.getElementById("error-message").textContent = "Failed to load data: " + (e instanceof Error ? e.message : String(e));
      errorBanner.classList.add("visible");
    }
  }
  function fallbackToPolling() {
    if (pollTimer) clearInterval(pollTimer);
    loadData();
    pollTimer = setInterval(loadData, 3e4);
  }
  function updateStats(s, timeline) {
    const set = (id, val) => {
      const el = document.getElementById(id);
      el.textContent = String(val);
      el.classList.remove("skeleton", "skeleton-value", "skeleton-detail");
    };
    set("stat-log-entries", formatNumber(s.log_entries));
    set("stat-outcomes", formatNumber(s.session_outcomes));
    set("stat-avg-tokens", formatNumber(s.tokens.avg));
    set("stat-max-tokens", "Max: " + formatNumber(s.tokens.max));
    set("stat-compactions", s.compaction.total_compacted);
    set("stat-savings", "Avg: " + formatNumber(s.compaction.avg_savings));
    const rate = s.idle_compact.confirmation_rate;
    set("stat-idle-rate", rate + "%");
    set("stat-idle-detail", s.idle_compact.confirmed + "/" + s.idle_compact.sent + " confirmed");
    set("stat-total-savings", formatNumber(s.compaction.total_savings));
    set("stat-avg-savings", "Max: " + formatNumber(s.compaction.max_savings));
    const rangeEl = document.getElementById("date-range-indicator");
    const rangeText = document.getElementById("date-range-text");
    const headerRange = document.getElementById("header-date-range");
    const headerSavings = document.getElementById("header-total-savings");
    if (timeline && timeline.token_timeline && timeline.token_timeline.length > 0) {
      const timestamps = timeline.token_timeline.map((p) => p.ts).filter((t) => typeof t === "number");
      if (timestamps.length > 0) {
        const minTs = Math.min(...timestamps);
        const maxTs = Math.max(...timestamps);
        const fmtOpts = { month: "short", day: "numeric", hour: "numeric", minute: "2-digit" };
        const fromStr = new Date(minTs * 1e3).toLocaleString(void 0, fmtOpts);
        const toStr = new Date(maxTs * 1e3).toLocaleString(void 0, fmtOpts);
        const rangeStr = fromStr + " \u2014 " + toStr;
        rangeText.textContent = "Data range: " + rangeStr;
        rangeEl.style.display = "block";
        if (headerRange) headerRange.textContent = rangeStr;
      } else {
        rangeEl.style.display = "none";
        if (headerRange) headerRange.textContent = "";
      }
    } else {
      rangeEl.style.display = "none";
      if (headerRange) headerRange.textContent = "";
    }
    if (headerSavings) headerSavings.textContent = "Total Savings: " + formatNumber(s.compaction.total_savings);
  }
  function updateCharts(timeline, stats) {
    const c = getChartColors();
    const commonScales = {
      x: { ticks: { color: c.text, maxTicksLimit: 10, font: { size: 11 } }, grid: { color: c.grid, drawBorder: false } },
      y: { ticks: { color: c.text, callback: (v) => formatNumber(typeof v === "string" ? parseFloat(v) : v), font: { size: 11 } }, grid: { color: c.grid, drawBorder: false } }
    };
    const legendOpts = { labels: { color: c.text, font: { size: 11 }, usePointStyle: true, pointStyleWidth: 8, padding: 16 } };
    const hasTokens = timeline.token_timeline.length > 0;
    document.getElementById("tokenChart").style.display = hasTokens ? "" : "none";
    document.getElementById("token-empty").style.display = hasTokens ? "none" : "";
    if (hasTokens) {
      if (tokenChart) tokenChart.destroy();
      const allTsSet = /* @__PURE__ */ new Set();
      const trajectories = timeline.session_trajectories || {};
      const hasTrajectories = Object.keys(trajectories).length > 0;
      if (hasTrajectories) {
        Object.values(trajectories).forEach((points) => {
          points.forEach((p) => allTsSet.add(p.ts));
        });
      } else {
        timeline.token_timeline.forEach((p) => allTsSet.add(p.ts));
      }
      const allTsSorted = [...allTsSet].sort((a, b) => a - b);
      const labels = allTsSorted.map((ts) => formatTime(ts));
      const tsToIndex = {};
      allTsSorted.forEach((ts, i) => {
        tsToIndex[ts] = i;
      });
      const sessionColors = [
        "#f97583",
        "#56d364",
        "#e3b341",
        "#d2a8ff",
        "#ffab70",
        "#f778ba",
        "#79c0ff",
        "#ffa198",
        "#8957e5",
        "#7ee787",
        "#ffd700",
        "#3fb950",
        "#db61a2",
        "#a5d6ff",
        "#f0883e"
      ];
      const sessionLabels = timeline.session_labels || {};
      const sessionStatus = timeline.session_status || {};
      const sessionIds = Object.keys(trajectories).filter((sid) => sessionStatus[sid] === "active").sort();
      const datasets = sessionIds.map((sid, idx) => {
        const points = trajectories[sid];
        const dataArr = new Array(allTsSorted.length).fill(null);
        points.forEach((p) => {
          const idx2 = tsToIndex[p.ts];
          if (idx2 !== void 0) dataArr[idx2] = p.tokens;
        });
        const color = sessionColors[idx % sessionColors.length];
        return {
          label: sessionLabels[sid] || sid,
          data: dataArr,
          borderColor: color,
          backgroundColor: color + "18",
          fill: false,
          tension: 0.3,
          pointRadius: 2,
          pointHoverRadius: 5,
          borderWidth: 2,
          spanGaps: true
        };
      });
      let activeMinTs = Infinity;
      let activeMaxTs = -Infinity;
      sessionIds.forEach((sid) => {
        trajectories[sid].forEach((p) => {
          if (p.ts < activeMinTs) activeMinTs = p.ts;
          if (p.ts > activeMaxTs) activeMaxTs = p.ts;
        });
      });
      const hasActiveSessions = activeMinTs !== Infinity;
      if (datasets.length === 0) {
        const aggData = timeline.token_timeline.map((p) => {
          if (!hasActiveSessions || p.ts >= activeMinTs && p.ts <= activeMaxTs) {
            return p.tokens;
          }
          return null;
        });
        datasets.push({
          label: "Context Tokens",
          data: aggData,
          borderColor: c.accent,
          backgroundColor: c.accent + "18",
          fill: true,
          tension: 0.3,
          pointRadius: 2,
          pointHoverRadius: 5,
          borderWidth: 2,
          spanGaps: false
        });
      }
      const compactEvents2 = timeline.token_timeline.filter((p) => p.compacted);
      if (compactEvents2.length > 0 && allTsSorted.length > 0) {
        const compactData = new Array(allTsSorted.length).fill(null);
        for (const ev of compactEvents2) {
          let bestIdx = 0;
          let bestDiff = Math.abs(ev.ts - allTsSorted[0]);
          for (let i = 1; i < allTsSorted.length; i++) {
            const diff = Math.abs(ev.ts - allTsSorted[i]);
            if (diff < bestDiff) {
              bestDiff = diff;
              bestIdx = i;
            }
          }
          const ceiling = stats.thresholds?.ceiling;
          const clampedY = ceiling ? Math.min(ev.tokens, ceiling) : ev.tokens;
          compactData[bestIdx] = clampedY;
        }
        datasets.push({
          label: "Compaction",
          data: compactData,
          borderColor: "transparent",
          backgroundColor: "transparent",
          fill: false,
          tension: 0,
          pointBackgroundColor: c.red,
          pointBorderColor: c.red,
          pointRadius: 6,
          pointStyle: "triangle",
          pointHoverRadius: 8,
          spanGaps: false
        });
      }
      tokenChart = new Chart(document.getElementById("tokenChart"), {
        type: "line",
        data: {
          labels,
          datasets
        },
        options: {
          responsive: true,
          maintainAspectRatio: false,
          interaction: { mode: "index", intersect: false },
          plugins: {
            legend: legendOpts,
            tooltip: { backgroundColor: "rgba(0,0,0,0.8)", titleFont: { size: 12 }, bodyFont: { size: 11 }, padding: 10, cornerRadius: 6 }
          },
          scales: {
            ...commonScales,
            y: {
              ...commonScales.y,
              suggestedMin: (() => {
                const allTokens = timeline.token_timeline.filter((p) => !p.compacted).map((p) => p.tokens);
                if (!allTokens.length) return 0;
                const dataMin = Math.min(...allTokens);
                const threshold = stats.thresholds?.threshold;
                const anchorMin = threshold && threshold < dataMin * 2 ? Math.min(dataMin - 5e3, threshold - 5e3) : dataMin - 5e3;
                return Math.max(0, anchorMin);
              })(),
              suggestedMax: (() => {
                const allTokens = timeline.token_timeline.filter((p) => !p.compacted).map((p) => p.tokens);
                if (!allTokens.length) return 1e5;
                const dataMax = Math.max(...allTokens);
                const ceiling = stats.thresholds?.ceiling;
                return ceiling ? Math.max(dataMax + 5e3, ceiling + 5e3) : dataMax + 1e4;
              })()
            }
          }
        },
        plugins: [{
          id: "thresholdLines",
          afterDraw(chart) {
            const thresholds = window.__lastStats?.thresholds;
            if (!thresholds) return;
            const ctx = chart.ctx;
            const yScale = chart.scales.y;
            const xScale = chart.scales.x;
            ctx.save();
            if (thresholds.threshold) {
              const y = yScale.getPixelForValue(thresholds.threshold);
              ctx.beginPath();
              ctx.setLineDash([6, 4]);
              ctx.strokeStyle = getComputedStyle(document.documentElement).getPropertyValue("--orange").trim();
              ctx.lineWidth = 1.5;
              ctx.moveTo(xScale.left, y);
              ctx.lineTo(xScale.right, y);
              ctx.stroke();
              ctx.fillStyle = ctx.strokeStyle;
              ctx.font = "11px " + getComputedStyle(document.documentElement).getPropertyValue("--font-mono").trim();
              ctx.fillText("Threshold " + formatNumber(thresholds.threshold), xScale.left + 4, y - 4);
            }
            if (thresholds.ceiling) {
              const y = yScale.getPixelForValue(thresholds.ceiling);
              ctx.beginPath();
              ctx.setLineDash([6, 4]);
              ctx.strokeStyle = getComputedStyle(document.documentElement).getPropertyValue("--red").trim();
              ctx.lineWidth = 1.5;
              ctx.moveTo(xScale.left, y);
              ctx.lineTo(xScale.right, y);
              ctx.stroke();
              ctx.fillStyle = ctx.strokeStyle;
              ctx.font = "11px " + getComputedStyle(document.documentElement).getPropertyValue("--font-mono").trim();
              ctx.fillText("Ceiling " + formatNumber(thresholds.ceiling), xScale.left + 4, y - 4);
            }
            ctx.restore();
          }
        }]
      });
    }
    const hasSavings = timeline.compact_events.length > 0;
    document.getElementById("savingsChart").style.display = hasSavings ? "" : "none";
    document.getElementById("savings-empty").style.display = hasSavings ? "none" : "";
    if (hasSavings) {
      if (savingsChart) savingsChart.destroy();
      savingsChart = new Chart(document.getElementById("savingsChart"), {
        type: "bar",
        data: {
          labels: timeline.compact_events.map((e) => formatTime(e.ts)),
          datasets: [{
            label: "Tokens Saved",
            data: timeline.compact_events.map((e) => e.saved),
            backgroundColor: c.green + "99",
            borderColor: c.green,
            borderWidth: 1,
            borderRadius: 4
          }]
        },
        options: {
          responsive: true,
          maintainAspectRatio: false,
          plugins: { legend: legendOpts },
          scales: commonScales
        }
      });
    }
    const compactEvents = stats.compaction && stats.compaction.events || [];
    const ceBody = document.getElementById("compaction-events-body");
    const ceEmpty = document.getElementById("compaction-events-empty");
    const ceTable = document.getElementById("compaction-events-table");
    if (compactEvents.length > 0) {
      ceTable.style.display = "";
      ceEmpty.style.display = "none";
      ceBody.innerHTML = compactEvents.slice().reverse().map((e) => {
        const time = new Date(e.ts * 1e3).toLocaleTimeString();
        const savedK = (e.saved / 1e3).toFixed(1) + "k";
        const beforeK = (e.before / 1e3).toFixed(1) + "k";
        const afterK = (e.after / 1e3).toFixed(1) + "k";
        return `<tr>
        <td>${time}</td>
        <td>${e.session_id || "-"}</td>
        <td>${beforeK}</td>
        <td>${afterK}</td>
        <td style="color:var(--green,#4ade80);font-weight:600;">-${savedK}</td>
      </tr>`;
      }).join("");
    } else {
      ceTable.style.display = "none";
      ceEmpty.style.display = "";
    }
    if (idleChart) idleChart.destroy();
    const skipReasons = stats.idle_compact.skip_reasons || {};
    const sentUnconfirmed = Math.max(0, stats.idle_compact.sent - stats.idle_compact.confirmed);
    const reasonLabels = Object.keys(skipReasons);
    let idleLabels, idleData, idleColors;
    if (reasonLabels.length > 0) {
      idleLabels = ["Confirmed", ...reasonLabels, "Sent (unconfirmed)"];
      idleData = [stats.idle_compact.confirmed, ...reasonLabels.map((r) => skipReasons[r]), sentUnconfirmed];
      const reasonPalette = [c.orange, c.purple, "#79c0ff", "#56d364", "#e3b341", "#f778ba", "#a5d6ff"];
      idleColors = [c.green, ...reasonPalette.slice(0, reasonLabels.length), c.red];
    } else {
      idleLabels = ["Confirmed", "Skipped", "Sent (unconfirmed)"];
      idleData = [stats.idle_compact.confirmed, stats.idle_compact.skipped, sentUnconfirmed];
      idleColors = [c.green, c.orange, c.red];
    }
    idleChart = new Chart(document.getElementById("idleChart"), {
      type: "doughnut",
      data: {
        labels: idleLabels,
        datasets: [{
          data: idleData,
          backgroundColor: idleColors,
          borderWidth: 0,
          hoverOffset: 6
        }]
      },
      options: {
        responsive: true,
        maintainAspectRatio: false,
        cutout: "65%",
        plugins: { legend: { ...legendOpts, position: "bottom" } }
      }
    });
    if (activityChart) activityChart.destroy();
    const activityData = activityResolution === "minutes" ? timeline.minute_activity : timeline.hourly_activity;
    const timeKeys = Object.keys(activityData).sort();
    const hookNames = [...new Set(timeKeys.flatMap((k) => Object.keys(activityData[k])))];
    const palette = [c.accent, c.green, c.orange, c.red, c.purple, "#79c0ff", "#56d364", "#e3b341"];
    const displayKeys = activityResolution === "minutes" ? timeKeys.slice(-60) : timeKeys;
    activityChart = new Chart(document.getElementById("activityChart"), {
      type: "bar",
      data: {
        labels: displayKeys,
        datasets: hookNames.map((hook, i) => ({
          label: hook,
          data: displayKeys.map((k) => activityData[k][hook] || 0),
          backgroundColor: palette[i % palette.length] + "88",
          borderColor: palette[i % palette.length],
          borderWidth: 1,
          borderRadius: 2
        }))
      },
      options: {
        responsive: true,
        maintainAspectRatio: false,
        interaction: { mode: "index", intersect: false },
        plugins: { legend: { ...legendOpts, maxHeight: 60 } },
        scales: {
          x: { ...commonScales.x, stacked: true, ticks: { ...commonScales.x.ticks, maxTicksLimit: activityResolution === "minutes" ? 15 : 12 } },
          y: { ...commonScales.y, stacked: true }
        }
      }
    });
  }
  function updateHookTable(hooks) {
    const tbody = document.getElementById("hook-table-body");
    const sorted = Object.entries(hooks).sort((a, b) => b[1].total - a[1].total);
    if (sorted.length === 0) {
      tbody.innerHTML = '<tr><td colspan="5" class="empty-state">No hook data available</td></tr>';
      return;
    }
    tbody.innerHTML = sorted.map(([name, info]) => {
      const errorRate = info.total > 0 ? info.errors / info.total * 100 : 0;
      let badgeClass = "badge-green", statusText = "Healthy";
      if (errorRate > 10) {
        badgeClass = "badge-red";
        statusText = "Degraded";
      } else if (errorRate > 2) {
        badgeClass = "badge-orange";
        statusText = "Warning";
      }
      const errorTooltip = info.last_error ? ` title="${info.last_error.replace(/"/g, "&quot;")}" style="cursor:help;border-bottom:1px dotted var(--text-tertiary);"` : "";
      const errorCell = info.errors > 0 && info.last_error ? `<td${errorTooltip}>${info.errors}</td>` : `<td>${info.errors}</td>`;
      return `<tr>
      <td class="hook-name">${name}</td>
      <td>${formatNumber(info.total)}</td>
      ${errorCell}
      <td>${errorRate.toFixed(1)}%</td>
      <td><span class="badge ${badgeClass}">${statusText}</span></td>
    </tr>`;
    }).join("");
  }
  function switchTab(tabName) {
    document.querySelectorAll(".tab-btn").forEach((btn) => {
      const isActive = btn.id === "tab-" + tabName;
      btn.classList.toggle("active", isActive);
      btn.setAttribute("aria-selected", String(isActive));
    });
    document.querySelectorAll(".tab-panel").forEach((panel) => {
      panel.classList.toggle("active", panel.id === "panel-" + tabName);
    });
    if (tabName === "settings" && !_settingsData) loadSettings();
  }
  var _settingsData = null;
  var SETTING_LABELS = {
    "idle_compact_tokens": "Compaction Threshold",
    "idle_compact_ceiling": "Context Ceiling",
    "idle_compact_cache_ratio": "Cache Skip Ratio",
    "idle_compact_wait": "Idle Wait (seconds)"
  };
  var SETTING_DESCS = {
    "idle_compact_tokens": "Token count at which idle-compact triggers compaction evaluation.",
    "idle_compact_ceiling": "Hard upper limit for context tokens before forced compaction.",
    "idle_compact_cache_ratio": "Skip compaction when cache ratio exceeds this value (0.0\u20131.0).",
    "idle_compact_wait": "Seconds of user inactivity before idle-compact fires."
  };
  async function loadSettings() {
    try {
      const resp = await fetch("/api/config");
      if (!resp.ok) throw new Error("Failed to load config");
      _settingsData = await resp.json();
      renderSettings(_settingsData);
    } catch (e) {
      document.getElementById("settings-grid").innerHTML = '<div class="setting-card"><p style="color:var(--red)">Failed to load configuration: ' + (e instanceof Error ? e.message : String(e)) + "</p></div>";
    }
  }
  function renderSettings(data) {
    const grid = document.getElementById("settings-grid");
    const config = data.config || {};
    let html = "";
    for (const [key, info] of Object.entries(config)) {
      const label = SETTING_LABELS[key] || key;
      const desc = SETTING_DESCS[key] || "";
      const step = key === "idle_compact_cache_ratio" ? "0.01" : "1";
      const sourceClass = info.source === "env" ? "env" : info.source === "config.json" ? "config" : info.source === "calibrated" ? "calibrated" : "default";
      html += '<div class="setting-card"><label for="setting-' + key + '">' + label + '</label><div class="setting-desc">' + desc + '</div><input type="number" id="setting-' + key + '" value="' + info.value + '" step="' + step + '" ' + (info.min != null ? 'min="' + info.min + '" ' : "") + (info.max != null ? 'max="' + info.max + '" ' : "") + 'oninput="validateSetting(this, ' + (info.min || 0) + ", " + (info.max || 999999) + ')" /><div class="setting-meta"><span>Default: ' + (info.default != null ? info.default : "\u2014") + '</span><span class="setting-source ' + sourceClass + '">' + info.source + "</span></div></div>";
    }
    grid.innerHTML = html;
    document.getElementById("config-path-note").textContent = "Config file: " + (data.config_path || "~/.claude/context-guard/config.json");
    showFeedback("", "");
  }
  function validateSetting(input, min, max) {
    const val = parseFloat(input.value);
    if (isNaN(val) || val < min || val > max) {
      input.classList.add("invalid");
    } else {
      input.classList.remove("invalid");
    }
  }
  function applyPreset(name, evt) {
    if (!_settingsData || !_settingsData.presets || !_settingsData.presets[name]) return;
    const preset = _settingsData.presets[name];
    for (const [key, value] of Object.entries(preset)) {
      const input = document.getElementById("setting-" + key);
      if (input) {
        input.value = String(value);
        input.classList.remove("invalid");
      }
    }
    document.querySelectorAll(".preset-btn").forEach((btn) => btn.classList.remove("active"));
    evt.target.classList.add("active");
    showFeedback('Preset "' + name + '" applied. Click Save to persist.', "warning");
  }
  async function saveSettings() {
    const btn = document.getElementById("save-settings-btn");
    btn.disabled = true;
    btn.textContent = "Saving\u2026";
    const updates = {};
    let hasInvalid = false;
    for (const key of Object.keys(SETTING_LABELS)) {
      const input = document.getElementById("setting-" + key);
      if (!input) continue;
      if (input.classList.contains("invalid")) {
        hasInvalid = true;
        continue;
      }
      updates[key] = parseFloat(input.value);
    }
    if (hasInvalid) {
      showFeedback("Fix invalid values (highlighted in red) before saving.", "error");
      btn.disabled = false;
      btn.textContent = "\u{1F4BE} Save Changes";
      return;
    }
    try {
      const resp = await fetch("/api/config", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(updates)
      });
      const contentType = resp.headers.get("content-type") || "";
      let result = null;
      if (contentType.includes("application/json")) {
        result = await resp.json();
      }
      if (!resp.ok) {
        const errorMsg = result?.error || result?.message || "Server returned HTTP " + resp.status;
        showFeedback(errorMsg, "error");
      } else if (!result) {
        showFeedback("Save failed: server returned non-JSON response", "error");
      } else {
        _settingsData = result;
        renderSettings(result);
        const warnings = result.warnings || [];
        if (warnings.length > 0) {
          showFeedback("Saved with warnings: " + warnings.join("; "), "warning");
        } else {
          showFeedback("Configuration saved successfully.", "success");
        }
      }
    } catch (e) {
      showFeedback("Save failed: " + (e instanceof Error ? e.message : String(e)), "error");
    } finally {
      btn.disabled = false;
      btn.textContent = "\u{1F4BE} Save Changes";
    }
  }
  function showFeedback(msg, type) {
    const el = document.getElementById("settings-feedback");
    el.className = "settings-feedback " + type;
    el.textContent = msg;
    el.style.display = msg ? "block" : "none";
  }
  window.setDateFilter = setDateFilter;
  window.toggleTheme = toggleTheme;
  window.setResolution = setResolution;
  window.switchTab = switchTab;
  window.validateSetting = validateSetting;
  window.applyPreset = applyPreset;
  window.saveSettings = saveSettings;
  connectSSE();
  document.addEventListener("visibilitychange", () => {
    if (document.hidden) {
      if (eventSource) eventSource.close();
    } else {
      connectSSE();
    }
  });
})();
//# sourceMappingURL=main.js.map
