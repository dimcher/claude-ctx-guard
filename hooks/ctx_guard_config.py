"""Shared configuration resolution for claude-ctx-guard.

Used by both hook scripts and the CLI config tool. Resolution order:
env var > config.json > calibrated_thresholds.json (per-project) > hardcoded
default. Fails open on any error.
"""

import json
import os

CONFIG_PATH = os.path.join(os.path.expanduser("~/.claude/context-guard"), "config.json")
CALIBRATED_PATH = os.path.join(
    os.path.expanduser("~/.claude/context-guard"), "calibrated_thresholds.json"
)

# Maps ctx_guard_config keys to the keys calibrate-thresholds writes.
PROJECT_KEY_MAP = {
    "idle_compact_tokens": "compact_threshold",
    "idle_compact_ceiling": "ceiling",
}

DEFAULTS = {
    "idle_compact_tokens": 60000,
    "idle_compact_ceiling": 120000,
    "idle_compact_cache_ratio": 0.85,
    "idle_compact_wait": 300,
}

ENV_MAP = {
    "idle_compact_tokens": "IDLE_COMPACT_TOKENS",
    "idle_compact_ceiling": "IDLE_COMPACT_CEILING",
    "idle_compact_cache_ratio": "IDLE_COMPACT_CACHE_RATIO",
    "idle_compact_wait": "IDLE_COMPACT_WAIT",
}

TYPES = {
    "idle_compact_tokens": int,
    "idle_compact_ceiling": int,
    "idle_compact_cache_ratio": float,
    "idle_compact_wait": int,
}

VALIDATION = {
    "idle_compact_tokens": {"min": 10000, "max": 200000},
    "idle_compact_ceiling": {"min": 20000, "max": 500000},
    "idle_compact_cache_ratio": {"min": 0.0, "max": 1.0},
    "idle_compact_wait": {"min": 30, "max": 3600},
}

PRESETS = {
    "conservative": {
        "idle_compact_tokens": 80000,
        "idle_compact_ceiling": 150000,
        "idle_compact_cache_ratio": 0.90,
        "idle_compact_wait": 600,
    },
    "balanced": dict(DEFAULTS),
    "aggressive": {
        "idle_compact_tokens": 40000,
        "idle_compact_ceiling": 80000,
        "idle_compact_cache_ratio": 0.75,
        "idle_compact_wait": 120,
    },
}


def load_config():
    """Load config.json. Returns dict or empty dict on any error."""
    try:
        with open(CONFIG_PATH) as f:
            data = json.load(f)
        return data if isinstance(data, dict) else {}
    except (OSError, ValueError):
        return {}


def save_config(cfg):
    """Atomically write config dict to config.json. Creates parent dir if needed."""
    import tempfile

    dir_path = os.path.dirname(CONFIG_PATH)
    os.makedirs(dir_path, exist_ok=True)
    fd, tmp_path = tempfile.mkstemp(dir=dir_path, suffix=".tmp")
    try:
        with os.fdopen(fd, "w") as f:
            json.dump(cfg, f, indent=2)
            f.write("\n")
        os.replace(tmp_path, CONFIG_PATH)
    except BaseException:
        try:
            os.unlink(tmp_path)
        except OSError:
            pass
        raise


def update_config(updates):
    """Merge updates into existing config.json. Only overwrites keys present in updates."""
    existing = load_config()
    existing.update(updates)
    save_config(existing)


def load_calibrated():
    """Load calibrated_thresholds.json. Returns dict or empty dict on any error."""
    try:
        with open(CALIBRATED_PATH) as f:
            data = json.load(f)
        return data if isinstance(data, dict) else {}
    except (OSError, ValueError):
        return {}


def cwd_key():
    """Project key for calibrated thresholds (calibrate-thresholds uses cwd)."""
    return os.getcwd()


def json_number(key, raw):
    """A JSON number cast to the key's type; None for a bool, a string or a number that cannot be cast."""
    if isinstance(raw, bool) or not isinstance(raw, (int, float)):
        return None
    try:
        return TYPES[key](raw)
    except (ValueError, OverflowError):
        return None


def in_range(key, value):
    bounds = VALIDATION.get(key, {})
    lo, hi = bounds.get("min"), bounds.get("max")
    return (lo is None or value >= lo) and (hi is None or value <= hi)


def clamp(key, value):
    bounds = VALIDATION.get(key, {})
    lo, hi = bounds.get("min"), bounds.get("max")
    if lo is not None:
        value = max(lo, value)
    if hi is not None:
        value = min(hi, value)
    return value


def from_env(key):
    env_name = ENV_MAP.get(key)
    env_val = os.environ.get(env_name) if env_name else None
    if env_val is None:
        return None
    try:
        return TYPES.get(key, str)(env_val), "env"
    except (ValueError, TypeError):
        return None


def from_config_json(key):
    cfg = load_config()
    if key not in cfg:
        return None
    value = json_number(key, cfg[key])
    if value is None or not in_range(key, value):
        return None
    return value, "config.json"


def from_calibrated(key):
    cal_key = PROJECT_KEY_MAP.get(key)
    if cal_key is None:
        return None
    proj = load_calibrated().get(cwd_key())
    if not isinstance(proj, dict) or cal_key not in proj:
        return None
    value = json_number(key, proj[cal_key])
    return None if value is None else (clamp(key, value), "calibrated")


def resolve(key):
    """Resolve a single config key. Returns (value, source_label).

    Source label is one of: 'env', 'config.json', 'calibrated', 'default'.
    A source whose value has the wrong type (a bool or a string) or is outside the key's
    VALIDATION range is skipped for the next one. Calibrated numbers are clamped to the range.
    """
    for source in (from_env, from_config_json, from_calibrated):
        found = source(key)
        if found is not None:
            return found
    default = DEFAULTS.get(key)
    return TYPES.get(key, str)(default) if default is not None else None, "default"


def resolve_all():
    """Resolve all known keys. Returns dict of {key: (value, source)}."""
    return {key: resolve(key) for key in DEFAULTS}


def validate(key, value):
    """Validate a value for a config key. Returns (cast_value, error_msg|None)."""
    if key not in DEFAULTS:
        return None, f"Unknown key '{key}'. Valid keys: {', '.join(sorted(DEFAULTS))}"

    cast = TYPES[key]
    try:
        v = cast(value)
    except (ValueError, TypeError):
        return None, f"'{key}' must be {cast.__name__}, got '{value}'"

    bounds = VALIDATION.get(key, {})
    lo, hi = bounds.get("min"), bounds.get("max")
    if lo is not None and v < lo:
        return None, f"'{key}' must be >= {lo}, got {v}"
    if hi is not None and v > hi:
        return None, f"'{key}' must be <= {hi}, got {v}"

    return v, None


def cross_validate(updates, existing=None):
    """Check cross-key constraints. Returns list of warning strings.

    updates: dict of {key: new_value} being applied
    existing: current config dict (loaded from file); defaults to load_config()
    """
    if existing is None:
        existing = load_config()

    merged = dict(existing)
    merged.update(updates)

    warnings = []
    tokens = merged.get("idle_compact_tokens")
    ceiling = merged.get("idle_compact_ceiling")

    if tokens is not None and ceiling is not None:
        try:
            if int(tokens) >= int(ceiling):
                warnings.append(
                    f"idle_compact_tokens ({tokens}) >= idle_compact_ceiling ({ceiling}). "
                    "Threshold should be less than ceiling."
                )
        except (ValueError, TypeError):
            pass

    return warnings
