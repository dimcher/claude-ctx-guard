"use strict";
(function() {
	// src/tokenChart.ts
	var SERIES_DARK = [
		"#338ced",
		"#e76624",
		"#00a888",
		"#d28e05",
		"#e24d8b"
	];
	var SERIES_LIGHT = [
		"#257de0",
		"#f47230",
		"#00b894",
		"#f2a600",
		"#ee7fac"
	];
	var MIN_GAP_MS = 6e5;
	var GAP_FACTOR = 3;
	var LABEL_LINE_PX = 14;
	var END_LABEL_ROOM_PX = 170;
	var DROP_DOTS = [0, 5];
	var DROP_RING_PX = 8;
	var NICE_STEPS_MIN = [
		5,
		10,
		15,
		30,
		60,
		120,
		180,
		360,
		720,
		1440,
		2880,
		10080
	];
	var chart = null;
	var chartKey = "";
	var drawn = null;
	var slotBySession = /* @__PURE__ */ new Map();
	var hiddenBySession = /* @__PURE__ */ new Map();
	function isDarkTheme() {
		return document.documentElement.getAttribute("data-theme") !== "light";
	}
	function cssVar(name) {
		return getComputedStyle(document.documentElement).getPropertyValue(name).trim();
	}
	function shortTokens(n) {
		if (n == null) return "?";
		return n >= 1e3 ? Math.round(n / 1e3).toString() + "k" : Math.round(n).toString();
	}
	/** Color follows the session for the life of the page; past five, sessions are gray. */
	function sessionColor(id) {
		if ((slotBySession.get(id) ?? -1) < 0) {
			const used = new Set(slotBySession.values());
			const free = SERIES_DARK.findIndex((_c, i) => !used.has(i));
			slotBySession.set(id, free);
		}
		const slot = slotBySession.get(id) ?? -1;
		const palette = isDarkTheme() ? SERIES_DARK : SERIES_LIGHT;
		return slot >= 0 ? palette[slot] : cssVar("--text-secondary");
	}
	function releaseSlots(liveIds) {
		[...slotBySession.keys()].filter((id) => !liveIds.includes(id)).forEach((id) => slotBySession.delete(id));
	}
	function sessionName(timeline, id) {
		const folder = timeline.session_labels?.[id] ?? id;
		return id.slice(0, 4) + " · " + folder;
	}
	function whoText(by) {
		if (by === "auto") return "Claude auto";
		if (by === "ctx-guard") return "ctx-guard";
		if (by === "manual") return "you (/compact)";
		return "detected drop";
	}
	function markerSummary(m) {
		return shortTokens(m.before) + " → " + shortTokens(m.after);
	}
	function markerDetail(m) {
		const took = m.seconds ? ", took " + String(m.seconds) + " s" : "";
		const waited = m.by === "auto" && m.seconds ? " (you waited)" : "";
		return "Compaction by " + whoText(m.by) + ": " + markerSummary(m) + took + waited;
	}
	function readingPoints(points) {
		return points.map((p) => ({
			x: p.ts * 1e3,
			y: p.tokens,
			role: "reading"
		}));
	}
	/**
	* A compaction is two exact points: the size it started at and the size it left.
	* The null between them keeps Chart.js from drawing the drop; the overlay draws it dotted.
	*/
	function compactionPoints(m) {
		const top = {
			x: m.ts * 1e3,
			y: m.before,
			marker: m,
			role: "before"
		};
		if (m.after == null) return [top];
		return [
			top,
			{
				x: m.ts * 1e3 + .5,
				y: null
			},
			{
				x: m.ts * 1e3 + 1,
				y: m.after,
				marker: m,
				role: "after"
			}
		];
	}
	function withoutRepeats(points) {
		return points.filter((p, i) => {
			const prev = points[i - 1];
			return i === 0 || p.role !== "reading" || prev.x !== p.x || prev.y !== p.y;
		});
	}
	function medianGap(points) {
		const gaps = points.slice(1).map((p, i) => p.x - points[i].x).sort((a, b) => a - b);
		return gaps.length ? gaps[Math.floor(gaps.length / 2)] : 0;
	}
	/** Break the line where readings are far apart, so a long silence is not drawn as a trend. */
	function withGapBreaks(points) {
		const limit = Math.max(MIN_GAP_MS, GAP_FACTOR * medianGap(points));
		return points.flatMap((p, i) => {
			const prev = points[i - 1];
			return i > 0 && p.x - prev.x > limit ? [{
				x: (prev.x + p.x) / 2,
				y: null
			}, p] : [p];
		});
	}
	function seriesPoints(readings, markers) {
		const merged = [...readingPoints(readings), ...markers.flatMap(compactionPoints)];
		merged.sort((a, b) => a.x - b.x);
		return withGapBreaks(withoutRepeats(merged));
	}
	function shownSessionIds(timeline) {
		const status = timeline.session_status ?? {};
		return Object.keys(timeline.session_trajectories ?? {}).filter((id) => status[id] === "active" || status[id] === "idle").sort();
	}
	function buildSeries(timeline) {
		const ids = shownSessionIds(timeline);
		releaseSlots(ids);
		const markers = timeline.compaction_markers ?? [];
		return ids.map((id) => {
			const own = markers.filter((m) => m.session_id === id);
			return {
				id,
				name: sessionName(timeline, id),
				color: sessionColor(id),
				points: seriesPoints(timeline.session_trajectories?.[id] ?? [], own),
				markers: own
			};
		});
	}
	function fallbackSeries(timeline) {
		const points = timeline.token_timeline.map((p) => ({
			x: p.ts * 1e3,
			y: p.tokens,
			role: "reading"
		}));
		return [{
			id: "all",
			name: "Context tokens",
			color: sessionColor("all"),
			points: withGapBreaks(points),
			markers: []
		}];
	}
	function pointRadius(p) {
		if (p.role === "before") return 6;
		if (p.role === "after") return 0;
		return 2.5;
	}
	function pointStyle(p) {
		return p.marker?.by === "manual" && p.role === "before" ? "rectRot" : "circle";
	}
	/** ctx-guard and the user fill the marker; Claude auto is a ring, because it is the unplanned one. */
	function pointFill(p, color, surface) {
		return p.role === "before" && p.marker?.by === "auto" ? surface : color;
	}
	function pointBorder(p, color, surface) {
		return p.role === "before" && p.marker?.by !== "auto" ? surface : color;
	}
	function datasetFor(s, surface) {
		return {
			label: s.name,
			sessionId: s.id,
			data: s.points,
			parsing: false,
			borderColor: s.color,
			backgroundColor: s.color,
			borderWidth: 2,
			tension: 0,
			spanGaps: false,
			hidden: hiddenBySession.get(s.id) ?? false,
			pointRadius: s.points.map(pointRadius),
			pointHoverRadius: s.points.map((p) => pointRadius(p) + 2),
			pointHitRadius: 10,
			pointStyle: s.points.map(pointStyle),
			pointBackgroundColor: s.points.map((p) => pointFill(p, s.color, surface)),
			pointBorderColor: s.points.map((p) => pointBorder(p, s.color, surface)),
			pointBorderWidth: s.points.map((p) => p.role === "before" ? 2.5 : 1)
		};
	}
	function niceStepMs(rangeMs, maxTicks) {
		return (NICE_STEPS_MIN.find((m) => rangeMs / (m * 6e4) <= maxTicks) ?? 10080) * 6e4;
	}
	function niceTicks(min, max) {
		const step = niceStepMs(max - min, 8);
		const offset = new Date(min).getTimezoneOffset() * 6e4;
		const first = Math.ceil((min - offset) / step) * step + offset;
		const ticks = [];
		for (let t = first; t <= max; t += step) ticks.push(t);
		return ticks;
	}
	function tickLabel(value, index, ticks) {
		const d = new Date(value);
		const time = d.toLocaleTimeString(void 0, {
			hour: "2-digit",
			minute: "2-digit"
		});
		const prev = index > 0 ? new Date(ticks[index - 1].value) : null;
		return !prev || prev.toDateString() !== d.toDateString() ? d.toLocaleDateString(void 0, {
			month: "short",
			day: "numeric"
		}) + " " + time : time;
	}
	function dataExtent(series) {
		const points = series.flatMap((s) => s.points).filter((p) => p.y != null);
		const xs = points.map((p) => p.x);
		const ys = points.map((p) => p.y ?? 0);
		const now = Date.now();
		return {
			minX: xs.length ? xs.reduce((a, b) => Math.min(a, b)) : now - 36e5,
			maxX: xs.reduce((a, b) => Math.max(a, b), now),
			maxY: ys.reduce((a, b) => Math.max(a, b), 0)
		};
	}
	function yMax(dataMax, stats) {
		const ceiling = stats.thresholds?.ceiling ?? 0;
		return Math.ceil(Math.max(dataMax, ceiling) * 1.08 / 1e4) * 1e4;
	}
	function tooltipTitle(items) {
		const raw = items[0]?.raw;
		return raw ? new Date(raw.x).toLocaleString(void 0, {
			month: "short",
			day: "numeric",
			hour: "2-digit",
			minute: "2-digit"
		}) : "";
	}
	function tooltipLabel(item) {
		const raw = item.raw;
		if (raw.marker) return item.dataset.label + " — " + markerDetail(raw.marker);
		return item.dataset.label + ": " + shortTokens(raw.y);
	}
	function visibleSeries(c, series) {
		return series.filter((_s, i) => c.isDatasetVisible(i));
	}
	function drawReferenceLine(c, value, name) {
		if (!value) return;
		const { ctx, chartArea } = c;
		const y = c.scales.y.getPixelForValue(value);
		if (y < chartArea.top || y > chartArea.bottom) return;
		ctx.save();
		ctx.strokeStyle = cssVar("--text-secondary");
		ctx.globalAlpha = .6;
		ctx.lineWidth = 1;
		ctx.setLineDash([4, 4]);
		ctx.beginPath();
		ctx.moveTo(chartArea.left, y);
		ctx.lineTo(chartArea.right, y);
		ctx.stroke();
		ctx.globalAlpha = 1;
		ctx.fillStyle = cssVar("--text-secondary");
		ctx.font = "11px " + cssVar("--font-mono");
		ctx.textAlign = "right";
		ctx.fillText(name + " " + shortTokens(value), chartArea.right - 4, y - 4);
		ctx.restore();
	}
	function drawDrop(c, m) {
		if (m.after == null) return;
		const { ctx } = c;
		const x = c.scales.x.getPixelForValue(m.ts * 1e3);
		ctx.beginPath();
		ctx.moveTo(x, c.scales.y.getPixelForValue(m.before) + DROP_RING_PX);
		ctx.lineTo(x, c.scales.y.getPixelForValue(m.after));
		ctx.stroke();
	}
	/** Each compaction drop is drawn as a line of round dots, so it reads apart from the token trend. */
	function drawCompactionDrops(c, series) {
		const { ctx, chartArea } = c;
		ctx.save();
		ctx.beginPath();
		ctx.rect(chartArea.left, chartArea.top, chartArea.right - chartArea.left, chartArea.bottom - chartArea.top);
		ctx.clip();
		ctx.lineWidth = 2.5;
		ctx.lineCap = "round";
		ctx.setLineDash(DROP_DOTS);
		visibleSeries(c, series).forEach((s) => {
			ctx.strokeStyle = s.color;
			s.markers.forEach((m) => {
				drawDrop(c, m);
			});
		});
		ctx.restore();
	}
	function latestMarker(s) {
		return s.markers.length ? s.markers[s.markers.length - 1] : void 0;
	}
	/** Only the latest compaction of each line carries a printed label; the rest are on hover. */
	function drawLatestCompactionLabels(c, series) {
		const { ctx, chartArea } = c;
		const taken = [];
		ctx.save();
		ctx.fillStyle = cssVar("--text-primary");
		ctx.font = "600 11px " + cssVar("--font-mono");
		ctx.textAlign = "center";
		visibleSeries(c, series).forEach((s) => {
			const m = latestMarker(s);
			if (!m) return;
			const x = c.scales.x.getPixelForValue(m.ts * 1e3);
			const y = Math.max(chartArea.top + 10, c.scales.y.getPixelForValue(m.before) - 12);
			if (taken.some((t) => Math.abs(t.x - x) < 70 && Math.abs(t.y - y) < LABEL_LINE_PX) || x < chartArea.left || x > chartArea.right) return;
			ctx.fillText(markerSummary(m), x, y);
			taken.push({
				x,
				y
			});
		});
		ctx.restore();
	}
	function lastReading(s) {
		return [...s.points].reverse().find((p) => p.y != null);
	}
	function spreadLabels(ys, top, bottom) {
		const order = ys.map((y, i) => ({
			y,
			i
		})).sort((a, b) => a.y - b.y);
		order.forEach((o, k) => {
			if (k > 0) o.y = Math.max(o.y, order[k - 1].y + LABEL_LINE_PX);
		});
		const overflow = order.length ? Math.max(0, order[order.length - 1].y - bottom) : 0;
		const placed = Array.from({ length: ys.length }, () => 0);
		order.forEach((o) => {
			placed[o.i] = Math.max(top, o.y - overflow);
		});
		return placed;
	}
	/** Each line is named at its end, so the reader does not match colors against a legend. */
	function drawEndLabels(c, series) {
		const { ctx, chartArea } = c;
		const shown = visibleSeries(c, series).map((s) => ({
			s,
			last: lastReading(s)
		})).filter((e) => e.last !== void 0);
		const ys = spreadLabels(shown.map((e) => c.scales.y.getPixelForValue(e.last.y ?? 0)), chartArea.top + 6, chartArea.bottom);
		ctx.save();
		ctx.font = "11px " + cssVar("--font-mono");
		ctx.textBaseline = "middle";
		shown.forEach((e, i) => {
			const x = chartArea.right + 8;
			ctx.fillStyle = e.s.color;
			ctx.fillRect(x, ys[i] - 1, 10, 2);
			ctx.fillStyle = cssVar("--text-primary");
			const tokens = shortTokens(e.last.y) + "  ";
			ctx.fillText(tokens, x + 14, ys[i]);
			const nameX = x + 14 + ctx.measureText(tokens).width;
			ctx.fillStyle = cssVar("--text-secondary");
			ctx.fillText(fitText(ctx, e.s.name, c.width - nameX - 4), nameX, ys[i]);
		});
		ctx.restore();
	}
	function fitText(ctx, text, room) {
		if (ctx.measureText(text).width <= room) return text;
		let cut = text.length;
		while (cut > 1 && ctx.measureText(text.slice(0, cut) + "…").width > room) cut--;
		return text.slice(0, cut) + "…";
	}
	/** Reads the module's current data, so an in-place update redraws the overlay too. */
	var overlayPlugin = {
		id: "tokenOverlay",
		afterDatasetsDraw(c) {
			if (!drawn) return;
			drawReferenceLine(c, drawn.stats.thresholds?.threshold, "Threshold");
			drawReferenceLine(c, drawn.stats.thresholds?.ceiling, "Ceiling");
			drawCompactionDrops(c, drawn.series);
			drawLatestCompactionLabels(c, drawn.series);
			drawEndLabels(c, drawn.series);
		}
	};
	function rememberHidden() {
		chart?.data.datasets.forEach((d, i) => {
			hiddenBySession.set(d.sessionId, !(chart?.isDatasetVisible(i) ?? true));
		});
	}
	function chartOptions(series, stats, c) {
		const extent = dataExtent(series);
		return {
			responsive: true,
			maintainAspectRatio: false,
			animation: false,
			layout: { padding: { right: END_LABEL_ROOM_PX } },
			interaction: {
				mode: "nearest",
				axis: "xy",
				intersect: false
			},
			plugins: {
				legend: { labels: {
					color: c.text,
					font: { size: 11 },
					usePointStyle: true,
					pointStyle: "line",
					padding: 16
				} },
				tooltip: {
					backgroundColor: "rgba(0,0,0,0.85)",
					padding: 10,
					cornerRadius: 6,
					titleFont: { size: 12 },
					bodyFont: { size: 11 },
					callbacks: {
						title: tooltipTitle,
						label: tooltipLabel
					}
				}
			},
			scales: {
				x: {
					type: "linear",
					min: extent.minX,
					max: extent.maxX,
					afterBuildTicks: (axis) => {
						axis.ticks = niceTicks(axis.min, axis.max).map((value) => ({ value }));
					},
					ticks: {
						color: c.text,
						font: { size: 11 },
						maxRotation: 0,
						callback: tickLabel
					},
					grid: { color: c.grid }
				},
				y: {
					min: 0,
					max: yMax(extent.maxY, stats),
					ticks: {
						color: c.text,
						font: { size: 11 },
						callback: (v) => shortTokens(Number(v))
					},
					grid: { color: c.grid }
				}
			}
		};
	}
	function seriesFor(timeline) {
		const series = buildSeries(timeline);
		return series.length ? series : fallbackSeries(timeline);
	}
	function keyFor(series) {
		return (isDarkTheme() ? "dark|" : "light|") + series.map((s) => s.id).join(",");
	}
	function surfaceColor() {
		return cssVar("--surface") || "#161b22";
	}
	function createChart(canvas, series, stats, c) {
		chart = new Chart(canvas, {
			type: "line",
			data: { datasets: series.map((s) => datasetFor(s, surfaceColor())) },
			options: chartOptions(series, stats, c),
			plugins: [overlayPlugin]
		});
	}
	/** Swap in new points and scale limits without rebuilding, so hover and hidden lines survive. */
	function updateInPlace(live, series, stats) {
		series.forEach((s, i) => {
			Object.assign(live.data.datasets[i], datasetFor(s, surfaceColor()), { hidden: !live.isDatasetVisible(i) });
		});
		const extent = dataExtent(series);
		Object.assign(live.options.scales.x, {
			min: extent.minX,
			max: extent.maxX
		});
		Object.assign(live.options.scales.y, { max: yMax(extent.maxY, stats) });
		live.update("none");
	}
	/** Draws the per-session token chart; updates in place while the same sessions are shown. */
	function renderTokenChart(canvas, timeline, stats, c) {
		const series = seriesFor(timeline);
		const key = keyFor(series);
		drawn = {
			series,
			stats
		};
		if (chart && key === chartKey) {
			updateInPlace(chart, series, stats);
			return;
		}
		resetTokenChart();
		chartKey = key;
		createChart(canvas, series, stats, c);
	}
	function resetTokenChart() {
		rememberHidden();
		chart?.destroy();
		chart = null;
		chartKey = "";
	}
	// src/presets.ts
	var TOLERANCE = 1e-9;
	function fieldNumber(field) {
		if (!field || field.invalid || field.raw.trim() === "") return null;
		const value = Number(field.raw);
		return Number.isFinite(value) ? value : null;
	}
	function coversEveryField(preset, fieldKeys) {
		return fieldKeys.every((key) => key in preset);
	}
	function presetMatches(preset, fields) {
		return Object.entries(preset).every(([key, expected]) => {
			const value = fieldNumber(fields[key]);
			return value !== null && Math.abs(value - expected) < TOLERANCE;
		});
	}
	/**
	* The numbers the user changed, against what the page was showing. A value left alone is not sent, because saving it
	* would pin it in config.json and switch off its calibrated or environment source.
	*/
	function changedSettings(fields, shown) {
		const changed = {};
		for (const [key, field] of Object.entries(fields)) {
			const value = fieldNumber(field);
			const isShown = Math.abs(Number(value) - Number(shown[key])) < TOLERANCE;
			if (value !== null && !isShown) changed[key] = value;
		}
		return changed;
	}
	/**
	* Name of the first preset whose every value equals what the fields hold, or null.
	* A preset that leaves any field out never matches, so a partial preset cannot light up.
	*/
	function matchingPreset(fields, presets) {
		const fieldKeys = Object.keys(fields);
		if (fieldKeys.length === 0) return null;
		for (const [name, preset] of Object.entries(presets)) if (coversEveryField(preset, fieldKeys) && presetMatches(preset, fields)) return name;
		return null;
	}
	// src/liveStatus.ts
	/** Open sessions the live data still tracks: the same rule the tray uses for its count. */
	function openSessionCount(timeline) {
		const trajectories = timeline.session_trajectories || {};
		const status = timeline.session_status || {};
		return Object.keys(status).filter((sid) => status[sid] !== "closed" && sid in trajectories && trajectories[sid].length > 0).length;
	}
	function liveStatusText(timeline, time) {
		if (!timeline) return "Live · " + time;
		const count = openSessionCount(timeline);
		return "Live · " + count + (count === 1 ? " session" : " sessions") + " · " + time;
	}
	// src/streamFallback.ts
	var STREAM_GRACE_MS = 5e3;
	/** Milliseconds until a failing live stream should give way to polling; 0 means start now. */
	function pollingDelayMs(failingSince, now, streamClosed, graceMs = STREAM_GRACE_MS) {
		if (streamClosed) return 0;
		return Math.max(0, failingSince + graceMs - now);
	}
	// src/dom.ts
	/** Returns the element with this id, or throws a clear error when the page does not have it. */
	function requireElement(id, root = document) {
		const el = root.getElementById(id);
		if (!el) throw new Error("Missing element #" + id);
		return el;
	}
	// src/recallCard.ts
	var NO_RECALL_TEXT = "No recall yet";
	/** True when the recall block holds nothing worth showing. */
	function isRecallEmpty(recall) {
		if (!recall) return true;
		return recall.injections === 0 && recall.misses === 0 && recall.index_runs === 0 && recall.errors === 0;
	}
	function hitRateText(rate) {
		return rate === null ? "Hit rate: —" : "Hit rate: " + String(rate) + "%";
	}
	function errorsText(errors) {
		if (errors <= 0) return "";
		return String(errors) + (errors === 1 ? " error" : " errors");
	}
	/** The text for each line of the Recall card; `format` shortens big numbers. */
	function recallCardView(recall, format) {
		if (!recall || isRecallEmpty(recall)) return {
			value: NO_RECALL_TEXT,
			hitRate: "",
			tokens: "",
			indexRuns: "",
			errors: "",
			empty: true
		};
		return {
			value: format(recall.injections),
			hitRate: hitRateText(recall.hit_rate),
			tokens: format(recall.est_tokens_injected) + " tokens added",
			indexRuns: format(recall.index_runs) + (recall.index_runs === 1 ? " index run" : " index runs"),
			errors: errorsText(recall.errors),
			empty: false
		};
	}
	// src/techView.ts
	var NO_RESULT_LABEL = "no result logged";
	var GROUPS = {
		decided: {
			id: "decided",
			label: "Decided to compact",
			hint: "The hook chose to compact this session."
		},
		skipped: {
			id: "skipped",
			label: "Skipped",
			hint: "The hook looked and chose not to compact."
		},
		blocked: {
			id: "blocked",
			label: "Blocked",
			hint: "It wanted to compact but something stopped it."
		},
		waiting: {
			id: "waiting",
			label: "Waiting",
			hint: "It held off for now and will look again."
		},
		error: {
			id: "error",
			label: "Error",
			hint: "The hook failed."
		},
		none: {
			id: "none",
			label: "No result logged",
			hint: "The hook ran but wrote no result name."
		},
		other: {
			id: "other",
			label: "Other",
			hint: "Results this page does not know yet."
		}
	};
	var GROUP_ORDER = [
		"decided",
		"skipped",
		"blocked",
		"waiting",
		"error",
		"none",
		"other"
	];
	var GROUP_BY_RESULT = {
		"needs-compact": "decided",
		queued: "decided",
		sent: "decided",
		"compact-confirmed": "decided",
		"panel-compact": "decided",
		"ceiling-floor-applied": "decided",
		skipped: "skipped",
		"skipped-cache": "skipped",
		"skipped-low-gain": "skipped",
		"already-handled": "skipped",
		"screen-not-safe": "blocked",
		"no-tty": "blocked",
		"no-transcript": "blocked",
		"compact-missed": "blocked",
		"compact-unconfirmed": "blocked",
		paused: "blocked",
		"paused-after-misses": "blocked",
		"cache-wait-candidate": "waiting",
		"activity-during-wait": "waiting",
		error: "error",
		unknown: "none"
	};
	/** Which group a result name belongs to; names we do not know go to "other". */
	function classifyResult(name) {
		return GROUP_BY_RESULT[name] ?? "other";
	}
	function resultLabel(name) {
		return name === "unknown" ? NO_RESULT_LABEL : name;
	}
	function sortedByCount(results) {
		return Object.entries(results).map(([name, count]) => ({
			name,
			count
		})).sort((a, b) => b.count - a.count);
	}
	function sum(items) {
		return items.reduce((total, item) => total + item.count, 0);
	}
	/** Result counts split into the groups of GROUP_ORDER; empty groups are left out. */
	function groupResults(results) {
		const items = sortedByCount(results);
		return GROUP_ORDER.map((id) => {
			const inGroup = items.filter((item) => classifyResult(item.name) === id);
			return {
				group: GROUPS[id],
				total: sum(inGroup),
				items: inGroup
			};
		}).filter((entry) => entry.items.length > 0);
	}
	function percent(part, whole) {
		return whole > 0 ? Math.round(part / whole * 100) : 0;
	}
	/** One plain sentence about the most common skip, or an empty string when nothing was skipped. */
	function mostCommonSkipText(results) {
		const skips = sortedByCount(results).filter((item) => classifyResult(item.name) === "skipped");
		if (skips.length === 0) return "";
		const total = sum(skips);
		return "Most common skip: " + skips[0].name + ", " + String(percent(skips[0].count, total)) + "% of skips";
	}
	function truncate(text, max) {
		return text.length <= max ? text : text.slice(0, max - 1) + "…";
	}
	function formatUptime(seconds) {
		const minutes = Math.floor(seconds / 60);
		if (minutes < 1) return "under 1 min";
		const days = Math.floor(minutes / 1440);
		const hours = Math.floor(minutes % 1440 / 60);
		const rest = minutes % 60;
		if (days > 0) return String(days) + " d " + String(hours) + " h";
		if (hours > 0) return String(hours) + " h " + String(rest) + " min";
		return String(rest) + " min";
	}
	function formatBytes(bytes) {
		if (bytes === null) return "not found";
		if (bytes >= 1048576) return (bytes / 1048576).toFixed(1) + " MB";
		if (bytes >= 1024) return (bytes / 1024).toFixed(1) + " KB";
		return String(bytes) + " B";
	}
	/** "2 min ago" for an epoch time in seconds; `nowMs` is passed in so tests do not depend on the clock. */
	function formatAgo(epochSeconds, nowMs) {
		if (!epochSeconds) return "";
		const seconds = Math.max(0, Math.floor(nowMs / 1e3 - epochSeconds));
		if (seconds < 60) return "just now";
		const minutes = Math.floor(seconds / 60);
		if (minutes < 60) return String(minutes) + " min ago";
		const hours = Math.floor(minutes / 60);
		if (hours < 48) return String(hours) + " h ago";
		return String(Math.floor(hours / 24)) + " d ago";
	}
	function hookSegments(results) {
		return sortedByCount(results).map((item) => ({
			label: resultLabel(item.name),
			count: item.count,
			group: classifyResult(item.name)
		}));
	}
	function hookRow(name, info, nowMs) {
		const lastError = info.last_error ?? "";
		return {
			name,
			runs: info.total,
			errors: info.errors,
			errorRate: info.total > 0 ? info.errors / info.total * 100 : 0,
			lastError: truncate(lastError, 80),
			lastErrorFull: lastError,
			lastRunAgo: formatAgo(info.last_ts, nowMs),
			segments: hookSegments(info.results ?? {})
		};
	}
	/** One row per hook, busiest first. */
	function hookRows(hooks, nowMs) {
		return Object.entries(hooks).map(([name, info]) => hookRow(name, info, nowMs)).sort((a, b) => b.runs - a.runs);
	}
	function hasLastRun(rows) {
		return rows.some((row) => row.lastRunAgo !== "");
	}
	function rangeText(entry) {
		if (entry.min == null || entry.max == null) return "";
		return String(entry.min) + " to " + String(entry.max);
	}
	function configRow(key, entry) {
		const hasDefault = entry.default != null;
		return {
			key,
			value: String(entry.value),
			defaultValue: hasDefault ? String(entry.default) : "",
			source: entry.source,
			range: rangeText(entry),
			changed: hasDefault && entry.value !== entry.default
		};
	}
	function configRows(config) {
		return Object.entries(config).map(([key, entry]) => configRow(key, entry));
	}
	var MAX_STRING = 120;
	var MAX_ITEMS = 3;
	/** A copy of a payload for display: long strings are cut and long lists show their first items. */
	function shrinkForDisplay(value) {
		if (typeof value === "string") return truncate(value, MAX_STRING);
		if (Array.isArray(value)) return shrinkList(value);
		if (value !== null && typeof value === "object") return shrinkObject(value);
		return value;
	}
	function shrinkList(list) {
		const shown = list.slice(0, MAX_ITEMS).map(shrinkForDisplay);
		return list.length > MAX_ITEMS ? [...shown, "… " + String(list.length - MAX_ITEMS) + " more"] : shown;
	}
	function shrinkObject(object) {
		const keys = Object.keys(object);
		const shown = keys.slice(0, 12);
		const copy = {};
		for (const key of shown) copy[key] = shrinkForDisplay(object[key]);
		if (keys.length > shown.length) copy["…"] = String(keys.length - shown.length) + " more keys";
		return copy;
	}
	function payloadText(payload) {
		return payload === null || payload === void 0 ? "Nothing loaded yet." : JSON.stringify(shrinkForDisplay(payload), null, 2);
	}
	function isServerInfo(value) {
		if (value === null || typeof value !== "object") return false;
		const info = value;
		return typeof info.server === "string" && typeof info.version === "string" && Array.isArray(info.files);
	}
	/** Seconds since the server started, counted from the page clock so it keeps moving between fetches. */
	function uptimeSeconds(info, nowMs) {
		if (!Number.isFinite(info.started_at)) return info.uptime_s;
		return Math.max(0, nowMs / 1e3 - info.started_at);
	}
	// src/techTab.ts
	/** The Claude Code event that runs each hook. Checked against scripts/hooks.list by tests/test_tech_tab_components.py. */
	var HOOK_GROUPS = [
		{
			event: "PreToolUse",
			note: "Before Bash and Read",
			hooks: ["context-guard"]
		},
		{
			event: "PostToolUse",
			note: "After Bash and MCP tools",
			hooks: ["bash-budget", "output-budget"]
		},
		{
			event: "SessionStart",
			note: "After a compact",
			hooks: ["context-guard"]
		},
		{
			event: "UserPromptSubmit",
			note: "Every prompt",
			hooks: [
				"ctxwarn",
				"ctx-status",
				"recall"
			]
		},
		{
			event: "Notification",
			note: "Session goes idle",
			hooks: ["idle-compact"]
		},
		{
			event: "Stop",
			note: "Turn ends",
			hooks: ["session-snapshot"]
		},
		{
			event: "statusLine",
			note: "Status bar",
			hooks: ["ctx-statusline"]
		},
		{
			event: "By hand or from another hook",
			note: "Reports and helpers",
			hooks: [
				"calibrate-thresholds",
				"health-dashboard",
				"context-base",
				"context-guard-filter"
			]
		}
	];
	var DATA_FILES = [
		{
			name: "log.jsonl",
			writtenBy: "every hook"
		},
		{
			name: "session-outcomes.jsonl",
			writtenBy: "session-snapshot and idle-compact"
		},
		{
			name: "recall.db",
			writtenBy: "recall"
		}
	];
	var DOCS_BASE = "https://github.com/dimcher/context-guard/blob/master/docs/";
	var DOC_LINKS = [
		["How it works", "how-it-works"],
		["Observability", "observability"],
		["Dashboard", "dashboard"],
		["Configuration", "configuration"]
	];
	var state = {
		info: null,
		config: null
	};
	/** API rows the user opened, so a live re-render keeps them open. */
	var openApiPaths = /* @__PURE__ */ new Set();
	var loading = null;
	function el(tag, className = "", text = "", title = "") {
		const node = document.createElement(tag);
		if (className) node.className = className;
		if (text) node.textContent = text;
		if (title) node.title = title;
		return node;
	}
	function section(title, note = "") {
		const box = el("div", "tech-section");
		box.append(el("h2", "", title));
		if (note) box.append(el("p", "tech-note", note));
		return box;
	}
	function tableWrap(headers, rows) {
		const wrap = el("div", "table-wrapper");
		const table = el("table", "hook-table");
		const head = el("tr");
		head.append(...headers.map((text) => el("th", "", text)));
		const thead = el("thead");
		thead.append(head);
		table.append(thead);
		const body = el("tbody");
		body.append(...rows);
		table.append(body);
		wrap.append(table);
		return wrap;
	}
	function cell(text, className = "", title = "") {
		return el("td", className, text, title);
	}
	function systemFact(label, value) {
		const fact = el("div", "tech-fact");
		fact.append(el("span", "tech-fact-label", label), el("span", "tech-fact-value", value));
		return fact;
	}
	function fileLine(file, nowMs) {
		const ago = formatAgo(file.mtime, nowMs);
		const line = el("div", "tech-file", "", file.path);
		line.append(el("span", "tech-file-name", file.name));
		line.append(el("span", "tech-file-size", formatBytes(file.bytes)));
		line.append(el("span", "tech-file-time", ago ? "updated " + ago : ""));
		return line;
	}
	function renderSystem(info, nowMs) {
		if (!info) return null;
		const box = section("System");
		const facts = el("div", "tech-facts");
		facts.append(systemFact("Server", info.server === "rust" ? "Rust" : "Python"), systemFact("Version", info.version), systemFact("Running for", formatUptime(uptimeSeconds(info, nowMs))), systemFact("Port", String(info.port)));
		box.append(facts);
		const files = el("div", "tech-files");
		files.append(...info.files.map((file) => fileLine(file, nowMs)));
		box.append(files);
		return box;
	}
	function configTableRow(row) {
		const tr = el("tr", row.changed ? "tech-changed" : "");
		tr.append(cell(row.key, "hook-name"), cell(row.value));
		tr.append(cell(row.defaultValue), cell(row.source), cell(row.range));
		if (row.changed) tr.title = "Different from the default";
		return tr;
	}
	function renderConfig(config) {
		if (!config) return null;
		const box = section("Settings in use", "Rows in colour are different from the default.");
		const rows = configRows(config).map(configTableRow);
		box.append(tableWrap([
			"Setting",
			"Value",
			"Default",
			"Source",
			"Allowed range"
		], rows));
		return box;
	}
	function resultsBar(row) {
		const summary = row.segments.map((s) => s.label + ": " + String(s.count)).join(", ");
		const bar = el("div", "tech-stack", "", summary);
		bar.setAttribute("role", "img");
		bar.setAttribute("aria-label", summary);
		row.segments.forEach((segment) => {
			const part = el("span", "tech-seg tech-g-" + segment.group, "", segment.label + ": " + String(segment.count));
			part.style.flexGrow = String(segment.count);
			bar.append(part);
		});
		return bar;
	}
	function hookTableRow(row, showLastRun) {
		const tr = el("tr");
		const lastError = row.lastError ? cell(row.lastError, "tech-error", row.lastErrorFull) : cell("none");
		tr.append(cell(row.name, "hook-name"), cell(String(row.runs)), cell(String(row.errors)));
		tr.append(cell(row.errorRate.toFixed(1) + "%"), lastError);
		if (showLastRun) tr.append(cell(row.lastRunAgo));
		const barCell = el("td", "tech-bar-cell");
		barCell.append(resultsBar(row));
		tr.append(barCell);
		return tr;
	}
	function renderHooks(stats, nowMs) {
		const box = section("Hooks, for the selected range", "Bars show what each hook logged. Hover a part to see its count.");
		if (!stats || Object.keys(stats.hooks).length === 0) {
			box.append(el("p", "tech-empty", "No hook data in this range."));
			return box;
		}
		const rows = hookRows(stats.hooks, nowMs);
		const showLastRun = hasLastRun(rows);
		const headers = [
			"Hook",
			"Runs",
			"Errors",
			"Error rate",
			"Last error"
		];
		if (showLastRun) headers.push("Last run");
		headers.push("Results");
		box.append(tableWrap(headers, rows.map((row) => hookTableRow(row, showLastRun))));
		return box;
	}
	function eventRow(name, count, max, group) {
		const row = el("div", "tech-event", "", resultLabel(name) + ": " + String(count));
		const track = el("div", "tech-track");
		const fill = el("div", "tech-fill tech-g-" + group);
		fill.style.width = String(max > 0 ? Math.max(2, count / max * 100) : 0) + "%";
		track.append(fill);
		row.append(el("span", "tech-event-name", resultLabel(name)), track, el("span", "tech-event-count", String(count)));
		return row;
	}
	function eventGroup(entry, max) {
		const box = el("div", "tech-event-group", "", entry.group.hint);
		const head = el("div", "tech-event-head");
		head.append(el("span", "tech-g-dot tech-g-" + entry.group.id), el("strong", "", entry.group.label));
		head.append(el("span", "tech-event-total", String(entry.total) + " events"));
		box.append(head);
		box.append(...entry.items.map((item) => eventRow(item.name, item.count, max, entry.group.id)));
		return box;
	}
	function renderIdleEvents(stats) {
		const box = section("Idle-compact events, for the selected range");
		const results = stats?.hooks["idle-compact"]?.results ?? {};
		const groups = groupResults(results);
		if (groups.length === 0) {
			box.append(el("p", "tech-empty", "No idle-compact events in this range."));
			return box;
		}
		const max = Math.max(...groups.flatMap((g) => g.items.map((i) => i.count)));
		const skipLine = mostCommonSkipText(results);
		if (skipLine) box.append(el("p", "tech-highlight", skipLine));
		box.append(...groups.map((entry) => eventGroup(entry, max)));
		box.append(el("p", "tech-note", "These are events in the log, not runs. One run can write several events."));
		return box;
	}
	function chip(name) {
		return el("span", "tech-chip", name);
	}
	function groupBox(group) {
		const box = el("div", "tech-comp-box");
		box.append(el("strong", "", group.event), el("span", "tech-comp-note", group.note));
		const chips = el("div", "tech-chips");
		chips.append(...group.hooks.map((hook) => chip(hook)));
		box.append(chips);
		return box;
	}
	function fileBox(file) {
		const box = el("div", "tech-comp-box tech-comp-file");
		box.append(el("strong", "", file.name), el("span", "tech-comp-note", "written by " + file.writtenBy));
		return box;
	}
	function layer(label, boxes) {
		const row = el("div", "tech-layer");
		row.append(el("div", "tech-layer-label", label));
		const items = el("div", "tech-layer-items");
		items.append(...boxes);
		row.append(items);
		return row;
	}
	function serverBox(info) {
		const kind = info ? info.server === "rust" ? "Rust" : "Python" : "Python or Rust";
		const box = el("div", "tech-comp-box tech-comp-server");
		box.append(el("strong", "", "Dashboard server"), el("span", "tech-comp-note", kind + ", reads the files, serves this page"));
		return box;
	}
	function trayBox() {
		const box = el("div", "tech-comp-box tech-comp-server");
		box.append(el("strong", "", "Tray app"), el("span", "tech-comp-note", "menu bar icon, opens this dashboard"));
		return box;
	}
	function renderComponents(info) {
		const box = section("How the parts fit", "Claude Code runs the hooks. The hooks write files. The server reads them.");
		const diagram = el("div", "tech-diagram");
		diagram.append(layer("Claude Code event runs", HOOK_GROUPS.map(groupBox)), layer("Files in ~/.claude/context-guard", DATA_FILES.map(fileBox)), layer("Viewers", [serverBox(info), trayBox()]));
		box.append(diagram);
		return box;
	}
	function apiEntries() {
		return [
			{
				path: "/api/stats",
				text: "Counts per hook, tokens, compaction and idle-compact totals.",
				payload: () => window.__lastStats
			},
			{
				path: "/api/timeline",
				text: "Tokens over time, compactions and activity per hour.",
				payload: () => window.__lastTimeline
			},
			{
				path: "/api/live",
				text: "Live stream. Sends the stats and timeline again every few seconds.",
				payload: () => window.__lastStats
			},
			{
				path: "/api/config",
				text: "Every setting with its value, default and allowed range.",
				payload: () => state.config && { config: state.config }
			},
			{
				path: "/api/info",
				text: "Server kind, version, uptime and data files.",
				payload: () => state.info
			}
		];
	}
	function rememberOpen(path, open) {
		if (open) openApiPaths.add(path);
		else openApiPaths.delete(path);
	}
	function apiItem(entry) {
		const details = el("details", "tech-api");
		details.open = openApiPaths.has(entry.path);
		details.addEventListener("toggle", () => {
			rememberOpen(entry.path, details.open);
		});
		const summary = el("summary");
		summary.append(el("code", "", entry.path), el("span", "tech-api-text", entry.text));
		details.append(summary, el("pre", "tech-payload", payloadText(entry.payload())));
		return details;
	}
	function renderApi() {
		const box = section("API", "Open a row to see the last answer this page received.");
		box.append(...apiEntries().map((entry) => apiItem(entry)));
		return box;
	}
	function renderMore() {
		const box = section("More");
		const list = el("ul", "tech-links");
		DOC_LINKS.forEach(([label, page]) => {
			const link = el("a", "", label);
			link.href = DOCS_BASE + page + ".md";
			link.target = "_blank";
			link.rel = "noopener noreferrer";
			const item = el("li");
			item.append(link);
			list.append(item);
		});
		box.append(list);
		return box;
	}
	/** Draws every section of the tab from the latest stats and what the tab fetched. */
	function renderTechTab(stats) {
		const root = document.getElementById("tech-root");
		if (!root) return;
		const nowMs = Date.now();
		const parts = [
			renderSystem(state.info, nowMs),
			renderConfig(state.config),
			renderHooks(stats, nowMs),
			renderIdleEvents(stats),
			renderComponents(state.info),
			renderApi(),
			renderMore()
		];
		root.replaceChildren(...parts.filter((part) => part !== null));
	}
	async function fetchJson(path) {
		const response = await fetch(path, { signal: AbortSignal.timeout(1e4) });
		if (!response.ok) throw new Error("HTTP " + String(response.status));
		return response.json();
	}
	async function loadInfo() {
		try {
			const body = await fetchJson("/api/info");
			state.info = isServerInfo(body) ? body : null;
		} catch {
			state.info = null;
		}
	}
	async function loadConfig() {
		try {
			state.config = (await fetchJson("/api/config")).config;
		} catch {
			state.config = null;
		}
	}
	/** Called when the tab opens: shows what is known now, then fetches info and config and draws again. */
	async function openTechTab(stats) {
		safeRender(stats);
		loading ??= Promise.all([loadInfo(), loadConfig()]).then(() => void 0);
		await loading;
		loading = null;
		if (isTechTabActive()) safeRender(window.__lastStats);
	}
	function safeRender(stats) {
		try {
			renderTechTab(stats);
		} catch (error) {
			console.error("Technical Details tab failed to draw", error);
		}
	}
	function isTechTabActive() {
		return document.getElementById("panel-tech")?.classList.contains("active") ?? false;
	}
	// src/main.ts
	var savingsChart = null;
	var idleChart = null;
	var activityChart = null;
	var eventSource = null;
	var streamFailingSince = null;
	var graceTimer = null;
	var activityResolution = "hours";
	var currentDateFilterDays = 1;
	function setDateFilter(days) {
		currentDateFilterDays = days;
		document.querySelectorAll(".date-filter-btn").forEach((btn) => {
			btn.classList.toggle("active", Number(btn.dataset.days) === days);
		});
		reloadForDateFilter();
	}
	function dateFilterQuery() {
		return currentDateFilterDays > 0 ? "?days=" + currentDateFilterDays : "";
	}
	function reloadForDateFilter() {
		connectSSE();
		if (pollTimer) loadData();
	}
	function renderData(stats, timeline) {
		updateStats(stats, timeline);
		updateHookTable(stats.hooks);
		updateCompactionTable(stats.compaction.events ?? []);
		if (isTechTabActive()) renderTechTab(stats);
		updateCharts(timeline, stats);
	}
	function getPreferredTheme() {
		const stored = localStorage.getItem("ctx-guard-theme");
		if (stored) return stored;
		return window.matchMedia("(prefers-color-scheme: light)").matches ? "light" : "dark";
	}
	function applyTheme(theme) {
		document.documentElement.setAttribute("data-theme", theme);
		requireElement("theme-icon").textContent = theme === "dark" ? "☀️" : "🌙";
		localStorage.setItem("ctx-guard-theme", theme);
		resetTokenChart();
		if (window.__lastTimeline && window.__lastStats) updateCharts(window.__lastTimeline, window.__lastStats);
	}
	function toggleTheme() {
		applyTheme((document.documentElement.getAttribute("data-theme") || "dark") === "dark" ? "light" : "dark");
	}
	applyTheme(getPreferredTheme());
	var HTML_ESCAPES = {
		"&": "&amp;",
		"<": "&lt;",
		">": "&gt;",
		"\"": "&quot;",
		"'": "&#39;"
	};
	function escapeHtml(value) {
		return String(value).replace(/[&<>"']/g, (ch) => HTML_ESCAPES[ch]);
	}
	function formatNumber(n) {
		if (n == null || isNaN(n)) return "—";
		if (n >= 1e6) return (n / 1e6).toFixed(1) + "M";
		if (n >= 1e3) return (n / 1e3).toFixed(1) + "k";
		return Math.round(n).toLocaleString();
	}
	function formatTime(ts) {
		if (!ts) return "";
		const d = /* @__PURE__ */ new Date(ts * 1e3);
		return d.toLocaleDateString(void 0, {
			month: "short",
			day: "numeric"
		}) + " " + d.toLocaleTimeString(void 0, {
			hour: "2-digit",
			minute: "2-digit"
		});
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
		requireElement("res-minutes").setAttribute("aria-pressed", String(res === "minutes"));
		requireElement("res-hours").setAttribute("aria-pressed", String(res === "hours"));
		requireElement("res-minutes").style.background = res === "minutes" ? "var(--accent-subtle)" : "";
		requireElement("res-minutes").style.borderColor = res === "minutes" ? "var(--accent)" : "";
		requireElement("res-hours").style.background = res === "hours" ? "var(--accent-subtle)" : "";
		requireElement("res-hours").style.borderColor = res === "hours" ? "var(--accent)" : "";
		if (window.__lastTimeline && window.__lastStats) updateCharts(window.__lastTimeline, window.__lastStats);
	}
	function clearGraceTimer() {
		if (graceTimer) clearTimeout(graceTimer);
		graceTimer = null;
	}
	function closeStream() {
		clearGraceTimer();
		streamFailingSince = null;
		if (eventSource) eventSource.close();
		eventSource = null;
	}
	function checkFailingStream(source) {
		if (source !== eventSource || streamFailingSince === null) return;
		const delay = pollingDelayMs(streamFailingSince, Date.now(), source.readyState === EventSource.CLOSED);
		if (delay === 0) fallbackToPolling();
		else if (!graceTimer) graceTimer = setTimeout(() => {
			graceTimer = null;
			checkFailingStream(source);
		}, delay);
	}
	function connectSSE() {
		closeStream();
		const statusDot = requireElement("status-dot");
		const statusText = requireElement("status-text");
		const errorBanner = requireElement("error-banner");
		statusDot.className = "status-dot";
		statusText.textContent = "Connecting…";
		const source = new EventSource("/api/live" + dateFilterQuery());
		eventSource = source;
		source.onopen = () => {
			clearGraceTimer();
			streamFailingSince = null;
			stopPolling();
			statusDot.className = "status-dot live";
			statusText.textContent = liveStatusText(window.__lastTimeline, (/* @__PURE__ */ new Date()).toLocaleTimeString());
			errorBanner.classList.remove("visible");
		};
		source.onmessage = (event) => {
			try {
				const data = JSON.parse(event.data);
				window.__lastStats = data.stats;
				window.__lastTimeline = data.timeline;
				renderData(data.stats, data.timeline);
				statusText.textContent = liveStatusText(data.timeline, (/* @__PURE__ */ new Date()).toLocaleTimeString());
			} catch (e) {
				console.error("SSE parse error:", e);
			}
		};
		source.onerror = () => {
			if (!pollTimer) {
				statusDot.className = "status-dot error";
				statusText.textContent = "Reconnecting…";
			}
			if (streamFailingSince === null) streamFailingSince = Date.now();
			checkFailingStream(source);
		};
	}
	var pollTimer = null;
	async function loadData() {
		const statusDot = requireElement("status-dot");
		const statusText = requireElement("status-text");
		const errorBanner = requireElement("error-banner");
		statusDot.className = "status-dot";
		statusText.textContent = "Loading…";
		errorBanner.classList.remove("visible");
		try {
			const [statsRes, timelineRes] = await Promise.all([fetch("/api/stats" + dateFilterQuery(), { signal: AbortSignal.timeout(1e4) }), fetch("/api/timeline" + dateFilterQuery(), { signal: AbortSignal.timeout(1e4) })]);
			if (!statsRes.ok || !timelineRes.ok) throw new Error(`HTTP ${statsRes.status}/${timelineRes.status}`);
			const stats = await statsRes.json();
			const timeline = await timelineRes.json();
			window.__lastStats = stats;
			window.__lastTimeline = timeline;
			renderData(stats, timeline);
			statusDot.className = "status-dot live";
			statusText.textContent = liveStatusText(timeline, (/* @__PURE__ */ new Date()).toLocaleTimeString());
			errorBanner.classList.remove("visible");
		} catch (e) {
			statusDot.className = "status-dot error";
			statusText.textContent = "Error";
			requireElement("error-message").textContent = "Failed to load data: " + (e instanceof Error ? e.message : String(e));
			errorBanner.classList.add("visible");
		}
	}
	function stopPolling() {
		if (pollTimer) clearInterval(pollTimer);
		pollTimer = null;
	}
	function pollOnce() {
		if (eventSource && eventSource.readyState === EventSource.CLOSED) connectSSE();
		loadData();
	}
	function fallbackToPolling() {
		if (pollTimer) return;
		requireElement("status-text").textContent = "Disconnected — using polling";
		loadData();
		pollTimer = setInterval(pollOnce, 3e4);
	}
	function updateRecallCard(set, recall) {
		const view = recallCardView(recall, formatNumber);
		set("stat-recall", view.value);
		set("stat-recall-hit-rate", view.hitRate);
		set("stat-recall-tokens", view.tokens);
		set("stat-recall-index", view.indexRuns);
		set("stat-recall-errors", view.errors);
		requireElement("recall-card").classList.toggle("stat-card-empty", view.empty);
	}
	function updateStats(s, timeline) {
		const set = (id, val) => {
			const el = requireElement(id);
			el.textContent = String(val);
			el.classList.remove("skeleton", "skeleton-value", "skeleton-detail");
		};
		set("stat-log-entries", formatNumber(s.log_entries));
		set("stat-outcomes", formatNumber(s.session_outcomes));
		set("stat-avg-tokens", formatNumber(s.tokens.avg));
		set("stat-max-tokens", "Max: " + formatNumber(s.tokens.max));
		set("stat-compactions", s.compaction.total_compacted);
		set("stat-savings", "Avg: " + formatNumber(s.compaction.avg_savings));
		set("stat-idle-rate", s.idle_compact.confirmation_rate + "%");
		set("stat-idle-detail", s.idle_compact.confirmed + "/" + s.idle_compact.sent + " confirmed");
		set("stat-total-savings", formatNumber(s.compaction.total_savings));
		set("stat-avg-savings", "Max: " + formatNumber(s.compaction.max_savings));
		updateRecallCard(set, s.recall);
		const rangeEl = requireElement("date-range-indicator");
		const rangeText = requireElement("date-range-text");
		const headerRange = document.getElementById("header-date-range");
		const headerSavings = document.getElementById("header-total-savings");
		if (timeline.token_timeline.length > 0) {
			const timestamps = timeline.token_timeline.map((p) => p.ts).filter((t) => typeof t === "number");
			if (timestamps.length > 0) {
				const minTs = Math.min(...timestamps);
				const maxTs = Math.max(...timestamps);
				const fmtOpts = {
					month: "short",
					day: "numeric",
					hour: "numeric",
					minute: "2-digit"
				};
				const fromStr = (/* @__PURE__ */ new Date(minTs * 1e3)).toLocaleString(void 0, fmtOpts);
				const toStr = (/* @__PURE__ */ new Date(maxTs * 1e3)).toLocaleString(void 0, fmtOpts);
				const rangeStr = fromStr + " — " + toStr;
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
	function updateCompactionTable(compactEvents) {
		const ceBody = requireElement("compaction-events-body");
		const ceEmpty = requireElement("compaction-events-empty");
		const ceTable = requireElement("compaction-events-table");
		if (compactEvents.length > 0) {
			ceTable.style.display = "";
			ceEmpty.style.display = "none";
			ceBody.innerHTML = compactEvents.slice().reverse().map((e) => {
				const time = (/* @__PURE__ */ new Date(e.ts * 1e3)).toLocaleTimeString();
				const savedK = (e.saved / 1e3).toFixed(1) + "k";
				const beforeK = (e.before / 1e3).toFixed(1) + "k";
				const afterK = (e.after / 1e3).toFixed(1) + "k";
				return `<tr>
        <td>${escapeHtml(time)}</td>
        <td>${escapeHtml(e.session_id || "-")}</td>
        <td>${escapeHtml(beforeK)}</td>
        <td>${escapeHtml(afterK)}</td>
        <td style="color:var(--green,#4ade80);font-weight:600;">-${escapeHtml(savedK)}</td>
      </tr>`;
			}).join("");
		} else {
			ceTable.style.display = "none";
			ceEmpty.style.display = "";
		}
	}
	/** Chart.js comes from a CDN, so offline the page has to work without it. */
	function chartsAvailable() {
		return typeof Chart !== "undefined";
	}
	function updateCharts(timeline, stats) {
		if (!chartsAvailable()) return;
		const c = getChartColors();
		const commonScales = {
			x: {
				ticks: {
					color: c.text,
					maxTicksLimit: 10,
					font: { size: 11 }
				},
				grid: {
					color: c.grid,
					drawBorder: false
				}
			},
			y: {
				ticks: {
					color: c.text,
					callback: (v) => formatNumber(typeof v === "string" ? parseFloat(v) : v),
					font: { size: 11 }
				},
				grid: {
					color: c.grid,
					drawBorder: false
				}
			}
		};
		const legendOpts = { labels: {
			color: c.text,
			font: { size: 11 },
			usePointStyle: true,
			pointStyleWidth: 8,
			padding: 16
		} };
		const hasTokens = timeline.token_timeline.length > 0;
		requireElement("token-chart-wrap").style.display = hasTokens ? "" : "none";
		requireElement("token-empty").style.display = hasTokens ? "none" : "";
		if (hasTokens) renderTokenChart(document.getElementById("tokenChart"), timeline, stats, c);
		const hasSavings = timeline.compact_events.length > 0;
		requireElement("savingsChart").style.display = hasSavings ? "" : "none";
		requireElement("savings-empty").style.display = hasSavings ? "none" : "";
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
		if (idleChart) idleChart.destroy();
		const skipReasons = stats.idle_compact.skip_reasons || {};
		const sentUnconfirmed = Math.max(0, stats.idle_compact.sent - stats.idle_compact.confirmed);
		const reasonLabels = Object.keys(skipReasons);
		let idleLabels, idleData, idleColors;
		if (reasonLabels.length > 0) {
			idleLabels = [
				"Confirmed",
				...reasonLabels,
				"Sent (unconfirmed)"
			];
			idleData = [
				stats.idle_compact.confirmed,
				...reasonLabels.map((r) => skipReasons[r]),
				sentUnconfirmed
			];
			const reasonPalette = [
				c.orange,
				c.purple,
				"#79c0ff",
				"#56d364",
				"#e3b341",
				"#f778ba",
				"#a5d6ff"
			];
			idleColors = [
				c.green,
				...reasonPalette.slice(0, reasonLabels.length),
				c.red
			];
		} else {
			idleLabels = [
				"Confirmed",
				"Skipped",
				"Sent (unconfirmed)"
			];
			idleData = [
				stats.idle_compact.confirmed,
				stats.idle_compact.skipped,
				sentUnconfirmed
			];
			idleColors = [
				c.green,
				c.orange,
				c.red
			];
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
				plugins: { legend: {
					...legendOpts,
					position: "bottom"
				} }
			}
		});
		if (activityChart) activityChart.destroy();
		const activityData = activityResolution === "minutes" ? timeline.minute_activity : timeline.hourly_activity;
		const timeKeys = Object.keys(activityData).sort();
		const hookNames = [...new Set(timeKeys.flatMap((k) => Object.keys(activityData[k])))];
		const palette = [
			c.accent,
			c.green,
			c.orange,
			c.red,
			c.purple,
			"#79c0ff",
			"#56d364",
			"#e3b341"
		];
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
				interaction: {
					mode: "index",
					intersect: false
				},
				plugins: { legend: {
					...legendOpts,
					maxHeight: 60
				} },
				scales: {
					x: {
						...commonScales.x,
						stacked: true,
						ticks: {
							...commonScales.x.ticks,
							maxTicksLimit: activityResolution === "minutes" ? 15 : 12
						}
					},
					y: {
						...commonScales.y,
						stacked: true
					}
				}
			}
		});
	}
	function updateHookTable(hooks) {
		const tbody = requireElement("hook-table-body");
		const sorted = Object.entries(hooks).sort((a, b) => b[1].total - a[1].total);
		if (sorted.length === 0) {
			tbody.innerHTML = "<tr><td colspan=\"5\" class=\"empty-state\">No hook data available</td></tr>";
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
			const errorTooltip = info.last_error ? ` title="${escapeHtml(info.last_error)}" style="cursor:help;border-bottom:1px dotted var(--text-tertiary);"` : "";
			const errorCell = info.errors > 0 && info.last_error ? `<td${errorTooltip}>${escapeHtml(info.errors)}</td>` : `<td>${escapeHtml(info.errors)}</td>`;
			return `<tr>
      <td class="hook-name">${escapeHtml(name)}</td>
      <td>${escapeHtml(formatNumber(info.total))}</td>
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
		if (tabName === "about" && !_aboutLoaded) loadAbout();
		if (tabName === "tech") openTechTab(window.__lastStats);
	}
	var _settingsData = null;
	var SETTING_LABELS = {
		idle_compact_tokens: "Compaction Threshold",
		idle_compact_ceiling: "Context Ceiling",
		idle_compact_cache_ratio: "Cache Skip Ratio",
		idle_compact_wait: "Idle Wait (seconds)"
	};
	var SETTING_DESCS = {
		idle_compact_tokens: "Token count at which idle-compact triggers compaction evaluation.",
		idle_compact_ceiling: "Hard upper limit for context tokens before forced compaction.",
		idle_compact_cache_ratio: "Skip compaction when cache ratio exceeds this value (0.0–1.0).",
		idle_compact_wait: "Seconds of user inactivity before idle-compact fires."
	};
	async function loadSettings() {
		try {
			const resp = await fetch("/api/config");
			if (!resp.ok) throw new Error("Failed to load config");
			_settingsData = await resp.json();
			renderSettings(_settingsData);
		} catch (e) {
			requireElement("settings-grid").innerHTML = "<div class=\"setting-card\"><p style=\"color:var(--red)\">Failed to load configuration: " + escapeHtml(e instanceof Error ? e.message : String(e)) + "</p></div>";
		}
	}
	function settingCardHtml(key, info) {
		const label = SETTING_LABELS[key] || key;
		const desc = SETTING_DESCS[key] || "";
		const step = key === "idle_compact_cache_ratio" ? "0.01" : "1";
		const sourceClass = info.source === "env" ? "env" : info.source === "config.json" ? "config" : info.source === "calibrated" ? "calibrated" : "default";
		const inputId = escapeHtml("setting-" + key);
		return "<div class=\"setting-card\"><label for=\"" + inputId + "\">" + escapeHtml(label) + "</label><div class=\"setting-desc\">" + escapeHtml(desc) + "</div><input type=\"number\" id=\"" + inputId + "\" value=\"" + escapeHtml(info.value) + "\" step=\"" + step + "\" " + (info.min != null ? "min=\"" + escapeHtml(info.min) + "\" " : "") + (info.max != null ? "max=\"" + escapeHtml(info.max) + "\" " : "") + "data-min=\"" + escapeHtml(info.min || 0) + "\" data-max=\"" + escapeHtml(info.max || 999999) + "\" /><div class=\"setting-meta\"><span>Default: " + escapeHtml(info.default != null ? info.default : "—") + "</span><span class=\"setting-source " + sourceClass + "\">" + escapeHtml(info.source) + "</span></div></div>";
	}
	function renderSettings(data) {
		const grid = requireElement("settings-grid");
		const config = data.config;
		let html = "";
		for (const [key, info] of Object.entries(config)) html += settingCardHtml(key, info);
		grid.innerHTML = html;
		requireElement("config-path-note").textContent = "Config file: " + (data.config_path || "~/.claude/context-guard/config.json");
		showFeedback("", "");
		highlightMatchingPreset();
	}
	function settingFieldStates() {
		const fields = {};
		document.querySelectorAll("#settings-grid input[id^=\"setting-\"]").forEach((input) => {
			fields[input.id.slice(8)] = {
				raw: input.value,
				invalid: input.classList.contains("invalid")
			};
		});
		return fields;
	}
	function markPresetButtons(activeName) {
		document.querySelectorAll(".preset-btn").forEach((btn) => {
			const isActive = btn.dataset.arg === activeName;
			btn.classList.toggle("active", isActive);
			btn.setAttribute("aria-pressed", String(isActive));
		});
	}
	function highlightMatchingPreset() {
		const presets = _settingsData?.presets || {};
		markPresetButtons(matchingPreset(settingFieldStates(), presets));
	}
	function validateSetting(input, min, max) {
		const val = parseFloat(input.value);
		if (isNaN(val) || val < min || val > max) input.classList.add("invalid");
		else input.classList.remove("invalid");
	}
	function presetNamed(name) {
		const presets = _settingsData?.presets;
		return presets && name in presets ? presets[name] : void 0;
	}
	function applyPreset(name) {
		const preset = presetNamed(name);
		if (!preset) return;
		for (const [key, value] of Object.entries(preset)) {
			const input = document.getElementById("setting-" + key);
			if (input) {
				input.value = String(value);
				input.classList.remove("invalid");
			}
		}
		highlightMatchingPreset();
		showFeedback("Preset \"" + name + "\" applied. Click Save to persist.", "warning");
	}
	function shownSettings() {
		return Object.fromEntries(Object.entries(_settingsData?.config ?? {}).map(([key, info]) => [key, info.value]));
	}
	async function saveSettings() {
		const btn = document.getElementById("save-settings-btn");
		btn.disabled = true;
		btn.textContent = "Saving…";
		const fields = settingFieldStates();
		if (Object.values(fields).some((field) => field.invalid)) {
			showFeedback("Fix invalid values (highlighted in red) before saving.", "error");
			btn.disabled = false;
			btn.textContent = "💾 Save Changes";
			return;
		}
		const updates = changedSettings(fields, shownSettings());
		if (Object.keys(updates).length === 0) {
			showFeedback("Nothing to save: no value was changed.", "warning");
			btn.disabled = false;
			btn.textContent = "💾 Save Changes";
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
			if (contentType.includes("application/json")) result = await resp.json();
			if (!resp.ok) showFeedback(result?.error || result?.message || "Server returned HTTP " + resp.status, "error");
			else if (!result) showFeedback("Save failed: server returned non-JSON response", "error");
			else {
				await loadSettings();
				const warnings = result.warnings || [];
				if (warnings.length > 0) showFeedback("Saved with warnings: " + warnings.join("; "), "warning");
				else showFeedback("Configuration saved successfully.", "success");
			}
		} catch (e) {
			showFeedback("Save failed: " + (e instanceof Error ? e.message : String(e)), "error");
		} finally {
			btn.disabled = false;
			btn.textContent = "💾 Save Changes";
		}
	}
	function showFeedback(msg, type) {
		const el = requireElement("settings-feedback");
		el.className = "settings-feedback " + type;
		el.textContent = msg;
		el.style.display = msg ? "block" : "none";
	}
	var _aboutLoaded = false;
	function formatEpoch(epoch) {
		if (epoch == null || isNaN(epoch)) return "—";
		return (/* @__PURE__ */ new Date(epoch * 1e3)).toLocaleString(void 0, {
			year: "numeric",
			month: "short",
			day: "numeric",
			hour: "numeric",
			minute: "2-digit"
		});
	}
	function formatDuration(seconds) {
		if (!isFinite(seconds) || seconds < 0) return "—";
		const totalMinutes = Math.floor(seconds / 60);
		const days = Math.floor(totalMinutes / 1440);
		const hours = Math.floor(totalMinutes % 1440 / 60);
		const minutes = totalMinutes % 60;
		const parts = [];
		if (days > 0) parts.push(days + "d");
		if (hours > 0) parts.push(hours + "h");
		parts.push(minutes + "m");
		return parts.join(" ");
	}
	function setAboutValue(id, text) {
		const el = document.getElementById(id);
		if (el) el.textContent = text;
	}
	async function loadAbout() {
		try {
			const resp = await fetch("/api/about", { signal: AbortSignal.timeout(1e4) });
			if (!resp.ok) throw new Error("HTTP " + resp.status);
			const about = await resp.json();
			_aboutLoaded = true;
			renderAbout(about);
		} catch (e) {
			const note = document.getElementById("about-note");
			if (note) {
				note.style.display = "block";
				note.textContent = "Install details unavailable (" + escapeHtml(e instanceof Error ? e.message : String(e)) + "): this dashboard server build does not expose /api/about. The links below still work.";
			}
			setAboutValue("about-version", "—");
			setAboutValue("about-installed", "—");
			setAboutValue("about-updated", "—");
			setAboutValue("about-server", "—");
		}
	}
	function renderAbout(about) {
		setAboutValue("about-version", about.version || "unknown");
		const releaseEl = document.getElementById("about-release");
		if (releaseEl) {
			if (about.release_url) {
				const a = document.createElement("a");
				a.href = about.release_url;
				a.target = "_blank";
				a.rel = "noopener noreferrer";
				a.style.color = "var(--accent)";
				a.textContent = about.version ? "View " + about.version + " on GitHub" : "View on GitHub";
				releaseEl.replaceChildren(a);
			} else releaseEl.textContent = "—";
		}
		setAboutValue("about-installed", formatEpoch(about.installed_at));
		setAboutValue("about-updated", formatEpoch(about.last_updated));
		setAboutValue("about-server", "up " + formatDuration(about.server.uptime_seconds) + " (since " + formatEpoch(about.server.started_at) + ")");
		setAboutValue("about-state-dir", about.state_dir || "~/.claude/context-guard");
		const footerVersion = document.getElementById("footer-version");
		if (footerVersion && about.version) footerVersion.textContent = " " + about.version;
	}
	var CLICK_ACTIONS = {
		dateFilter: (el) => {
			setDateFilter(Number(el.dataset.days));
		},
		theme: () => {
			toggleTheme();
		},
		refresh: () => {
			loadData();
		},
		tab: (el) => {
			switchTab(el.dataset.arg || "");
		},
		resolution: (el) => {
			setResolution(el.dataset.arg || "");
		},
		save: () => {
			saveSettings();
		},
		preset: (el) => {
			applyPreset(el.dataset.arg || "");
		}
	};
	function handleClick(evt) {
		const target = evt.target;
		const el = target ? target.closest("[data-action]") : null;
		const action = el ? CLICK_ACTIONS[el.dataset.action || ""] : void 0;
		if (el && action) action(el);
	}
	function handleSettingInput(evt) {
		const input = evt.target;
		if (input.dataset.min === void 0) return;
		validateSetting(input, Number(input.dataset.min), Number(input.dataset.max));
		highlightMatchingPreset();
	}
	document.addEventListener("click", handleClick);
	requireElement("settings-grid").addEventListener("input", handleSettingInput);
	connectSSE();
	document.addEventListener("visibilitychange", () => {
		if (document.hidden) {
			closeStream();
			stopPolling();
		} else connectSSE();
	});
})();

//# sourceMappingURL=main.js.map