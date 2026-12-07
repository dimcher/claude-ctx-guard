class ClaudeCtxGuard < Formula
  desc "Smart auto-compaction hooks for Claude Code"
  homepage "https://github.com/dimcher/claude-ctx-guard"
  url "https://github.com/dimcher/claude-ctx-guard/archive/refs/heads/main.tar.gz"
  version "0.600.7"
  head "https://github.com/dimcher/claude-ctx-guard.git", branch: "main"

  depends_on "python@3"

  def install
    # Install hook scripts with correct filenames
    (libexec/"hooks").mkpath
    %w[idle-compact context-guard context-guard-filter ctxwarn
       mlx-signal-collector calibrate-thresholds health-dashboard].each do |hook_name|
      (libexec/"hooks"/hook_name).write(File.read("hooks/#{hook_name}"))
      chmod 0755, libexec/"hooks"/hook_name
    end

    # Install shared config module
    (libexec/"hooks"/"ctx_guard_config.py").write(File.read("hooks/ctx_guard_config.py"))
    chmod 0644, libexec/"hooks"/"ctx_guard_config.py"

    # Install CLI config tool
    bin.install "hooks/claude-ctx-guard-config" => "claude-ctx-guard-config"
    chmod 0755, bin/"claude-ctx-guard-config"

    # Install utility scripts
    %w[install.sh update.sh].each do |script|
      bin.install script => "claude-ctx-guard-#{script.sub('.sh', '')}"
      chmod 0755, bin/"claude-ctx-guard-#{script.sub('.sh', '')}"
    end

    # Install tests
    (libexec/"tests").mkpath
    Dir["tests/*.py"].each { |f| (libexec/"tests"/File.basename(f)).write(File.read(f)) }
  end

  def python3_path
    # Discover actual python3 path (Homebrew vs system)
    homebrew_python = "#{HOMEBREW_PREFIX}/bin/python3"
    File.exist?(homebrew_python) ? homebrew_python : "/usr/bin/python3"
  end

  def post_install
    hooks_dir = Pathname.new(ENV["HOME"])/".claude/scripts/hooks"
    state_dir = Pathname.new(ENV["HOME"])/".claude/context-guard"
    signals_dir = state_dir/"signals"
    settings_file = Pathname.new(ENV["HOME"])/".claude/settings.json"
    py = python3_path

    # Create directories
    [hooks_dir, state_dir/"spill", signals_dir, hooks_dir/".ctxwarn-state"].each(&:mkpath)

    # Symlink hooks into user's hooks directory
    Dir[libexec/"hooks/*"].each do |hook|
      target = hooks_dir/File.basename(hook)
      target.unlink if target.exist? || target.symlink?
      target.make_symlink(hook)
    end

    # Merge hook entries into settings.json (self-contained, no follow-up needed)
    if settings_file.exist?
      backup = settings_file.to_s + ".bak.#{Time.now.to_i}"
      FileUtils.cp(settings_file, backup)
      ohai "Backed up settings.json to #{backup}"
    end

    system py, "-c", <<~PYTHON
      import json, os
      settings_path = "#{settings_file}"
      hooks_dir = "#{hooks_dir}"
      py = "#{py}"
      try:
          with open(settings_path) as f:
              settings = json.load(f)
      except (OSError, ValueError):
          settings = {}
      if not isinstance(settings, dict):
          settings = {}
      hooks = settings.setdefault("hooks", {})
      our_hooks = {
          "PreToolUse": [{"matcher": "Bash|Read", "hooks": [{"type": "command", "command": f"{py} {hooks_dir}/context-guard"}]}],
          "UserPromptSubmit": [{"hooks": [{"type": "command", "command": f"{py} {hooks_dir}/ctxwarn"}]}],
          "Notification": [{"matcher": "idle_prompt", "hooks": [{"type": "command", "command": f"{py} {hooks_dir}/idle-compact"}]}]
      }
      markers = {"context-guard", "ctxwarn", "idle-compact"}
      for event_name, new_entries in our_hooks.items():
          existing = hooks.get(event_name, [])
          filtered = []
          for entry in existing:
              kept = [h for h in entry.get("hooks", []) if not any(m in h.get("command", "") for m in markers)]
              if kept:
                  entry["hooks"] = kept
                  filtered.append(entry)
          filtered.extend(new_entries)
          hooks[event_name] = filtered
      with open(settings_path, "w") as f:
          json.dump(settings, f, indent=2)
          f.write("\\n")
    PYTHON

    ohai "Hooks installed and wired into settings.json"
    ohai "Run 'claude-ctx-guard-config show' to review thresholds, or 'claude-ctx-guard-config wizard' to customize."
    ohai "Restart Claude Code to activate."
  end

  def post_upgrade
    # Re-run post_install logic to refresh symlinks and reconcile settings.json
    post_install
  end

  test do
    assert_predicate libexec/"hooks/idle-compact", :exist?
    assert_predicate libexec/"hooks/context-guard", :exist?
    assert_predicate libexec/"hooks/ctxwarn", :exist?
    system "python3", "-m", "py_compile", libexec/"hooks/idle-compact"
    system "python3", "-m", "py_compile", libexec/"hooks/context-guard"
    system "python3", "-m", "py_compile", libexec/"hooks/ctxwarn"
  end
end