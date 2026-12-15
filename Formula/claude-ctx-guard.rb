require "digest"
require "fileutils"

class ClaudeCtxGuard < Formula
  desc "Smart auto-compaction hooks for Claude Code"
  homepage "https://github.com/dimcher/claude-ctx-guard"
  url "https://github.com/dimcher/claude-ctx-guard/archive/refs/tags/vVERSION.tar.gz"
  sha256 "SHA256_OF_THE_TAG_TARBALL"
  head "https://github.com/dimcher/claude-ctx-guard.git", branch: "master"

  depends_on "python@3"

  def install
    # Install hook scripts with correct filenames
    (libexec/"hooks").mkpath
    %w[idle-compact context-guard context-guard-filter ctxwarn bash-budget output-budget
       calibrate-thresholds health-dashboard context-base ctx-status].each do |hook_name|
      (libexec/"hooks"/hook_name).write(File.read("hooks/#{hook_name}"))
      chmod 0755, libexec/"hooks"/hook_name
    end

    # Install shared config module
    (libexec/"hooks"/"ctx_guard_config.py").write(File.read("hooks/ctx_guard_config.py"))
    chmod 0644, libexec/"hooks"/"ctx_guard_config.py"
    %w[ctx_guard_settings.py ctx_guard_trim_check.py ctx_guard_compact_points.py ctx_guard_log.py].each do |mod|
      (libexec/"hooks"/mod).write(File.read("hooks/#{mod}"))
      chmod 0644, libexec/"hooks"/mod
    end

    # Install CLI tools
    bin.install "hooks/claude-ctx-guard-config" => "claude-ctx-guard-config"
    chmod 0755, bin/"claude-ctx-guard-config"
    bin.install "bin/ctx-guard" => "ctx-guard"
    chmod 0755, bin/"ctx-guard"

    (libexec/"VERSION").write("v#{version}\n")
    (libexec/"bin").install "bin/shrink", "bin/claude-roomy"
    bin.install_symlink libexec/"bin/claude-roomy"

    (libexec/"dashboard/dist").mkpath
    %w[server.py index.html dist/main.js dist/main.js.map].each do |file|
      (libexec/"dashboard"/file).write(File.read("dashboard/#{file}"))
      chmod 0644, libexec/"dashboard"/file
    end

    # Install utility scripts
    %w[install.sh update.sh].each do |script|
      bin.install script => "claude-ctx-guard-#{script.sub('.sh', '')}"
      chmod 0755, bin/"claude-ctx-guard-#{script.sub('.sh', '')}"
    end

    # Install /ctxGuard skill
    (libexec/"skills/ctxGuard").mkpath
    if File.exist?("skills/ctxGuard/SKILL.md")
      (libexec/"skills/ctxGuard/SKILL.md").write(File.read("skills/ctxGuard/SKILL.md"))
      chmod 0644, libexec/"skills/ctxGuard/SKILL.md"
    end

    # Install tests
    (libexec/"tests").mkpath
    Dir["tests/*.py"].each { |f| (libexec/"tests"/File.basename(f)).write(File.read(f)) }
    (libexec/"tests/fixtures").mkpath
    Dir["tests/fixtures/*.json"].each { |f| (libexec/"tests/fixtures"/File.basename(f)).write(File.read(f)) }
  end

  def python3_path
    # Discover actual python3 path (Homebrew vs system)
    homebrew_python = "#{HOMEBREW_PREFIX}/bin/python3"
    File.exist?(homebrew_python) ? homebrew_python : "/usr/bin/python3"
  end

  def remove_old_mlx(hooks_dir, signals_dir)
    plist = Pathname.new(ENV["HOME"])/"Library/LaunchAgents/com.claude.mlx-signal-collector.plist"
    if plist.exist?
      system "launchctl", "unload", plist.to_s
      plist.delete
    end
    collector = hooks_dir/"mlx-signal-collector"
    collector.unlink if collector.symlink? || collector.exist?
    %w[mlx.json idle_compact.json].each do |name|
      stale = signals_dir/name
      stale.delete if stale.exist?
    end
  end

  def hook_manifest(manifest_file)
    return {} unless manifest_file.file?

    manifest_file.readlines.each_with_object({}) do |line, shas|
      sha, name = line.split
      shas[name] = sha if name
    end
  end

  def link_into_libexec?(target)
    return false unless target.symlink?

    resolved = target.dirname.join(target.readlink).cleanpath.to_s
    resolved.include?("/claude-ctx-guard/") && resolved.include?("/libexec/")
  end

  def matches_manifest?(target, manifest)
    recorded = manifest[target.basename.to_s]
    !recorded.nil? && target.file? && Digest::SHA256.file(target).hexdigest == recorded
  end

  def hook_replaceable?(target, shipped, manifest)
    return true unless target.exist? || target.symlink?

    link_into_libexec?(target) || (target.file? && FileUtils.identical?(target, shipped)) ||
      matches_manifest?(target, manifest)
  end

  def link_hook(shipped, hooks_dir, manifest)
    target = hooks_dir/shipped.basename
    unless hook_replaceable?(target, shipped, manifest)
      opoo "#{target} exists and is not ours; left as is"
      return
    end
    target.unlink if target.exist? || target.symlink?
    target.make_symlink(shipped)
  end

  def link_hooks(shipped_dir, hooks_dir, manifest_file)
    manifest = hook_manifest(manifest_file)
    Pathname.glob(shipped_dir/"*").each { |hook| link_hook(hook, hooks_dir, manifest) }
  end

  def link_version_file(target)
    unless link_into_libexec?(target) || !(target.exist? || target.symlink?)
      opoo "#{target} exists and is not ours; left as is"
      return
    end
    target.unlink if target.symlink?
    target.dirname.mkpath
    target.make_symlink(libexec/"VERSION")
  end

  def post_install
    hooks_dir = Pathname.new(ENV["HOME"])/".claude/scripts/hooks"
    state_dir = Pathname.new(ENV["HOME"])/".claude/context-guard"
    signals_dir = state_dir/"signals"
    settings_file = Pathname.new(ENV["HOME"])/".claude/settings.json"
    py = python3_path

    # Create directories
    [hooks_dir, state_dir/"spill", signals_dir, hooks_dir/".ctxwarn-state"].each(&:mkpath)

    remove_old_mlx(hooks_dir, signals_dir)

    # Symlink hooks into user's hooks directory
    link_hooks(libexec/"hooks", hooks_dir, state_dir/"installed-hooks.sha256")

    scripts_bin = Pathname.new(ENV["HOME"])/".claude/scripts/bin"
    scripts_bin.mkpath
    shrink_target = scripts_bin/"shrink"
    if shrink_target.symlink? || !shrink_target.exist?
      shrink_target.unlink if shrink_target.symlink?
      shrink_target.make_symlink(libexec/"bin/shrink")
    else
      opoo "#{shrink_target} exists and is not ours; left as is"
    end

    link_version_file(Pathname.new(ENV["HOME"])/".claude/scripts/VERSION")

    # Merge hook entries into settings.json (self-contained, no follow-up needed)
    unless system py, (hooks_dir/"ctx_guard_settings.py").to_s, settings_file.to_s, hooks_dir.to_s, py
      opoo "settings.json was not changed: it does not parse as JSON. Fix it, then run 'brew postinstall claude-ctx-guard'"
      return
    end

    ohai "Hooks installed and wired into settings.json"

    # Install /ctxGuard skill (opt-out via CONTEXT_GUARD_SKIP_SKILL=1)
    unless ENV["CONTEXT_GUARD_SKIP_SKILL"] == "1"
      skill_src = libexec/"skills/ctxGuard/SKILL.md"
      if skill_src.exist?
        skills_dir = Pathname.new(ENV["HOME"])/".claude/skills/ctxGuard"
        skills_dir.mkpath
        skill_target = skills_dir/"SKILL.md"
        skill_target.unlink if skill_target.exist? || skill_target.symlink?
        skill_target.make_symlink(skill_src)
        ohai "/ctxGuard skill installed at #{skills_dir}"
      end
    end

    ohai "Run 'claude-ctx-guard-config show' to review thresholds, or 'claude-ctx-guard-config wizard' to customize."
    ohai "Restart Claude Code to activate."
  end

  def post_upgrade
    # Re-run post_install logic to refresh symlinks and reconcile settings.json
    post_install
  end

  def caveats
    <<~EOS
      Before `brew uninstall claude-ctx-guard`, take the hooks out of settings.json:
        python3 #{opt_libexec}/hooks/ctx_guard_settings.py --remove ~/.claude/settings.json
      Hooks set up by this version skip quietly when their script is gone. Hooks set up by
      older versions block every prompt and Read once the files are deleted.

      The /ctxGuard skill symlink at ~/.claude/skills/ctxGuard/SKILL.md becomes a broken
      link after uninstall. Remove it manually:
        rm -rf ~/.claude/skills/ctxGuard
    EOS
  end

  test do
    assert_predicate libexec/"hooks/idle-compact", :exist?
    assert_predicate libexec/"hooks/context-guard", :exist?
    assert_predicate libexec/"hooks/ctxwarn", :exist?
    assert_predicate libexec/"hooks/bash-budget", :exist?
    assert_predicate libexec/"hooks/output-budget", :exist?
    system "python3", "-m", "py_compile", libexec/"hooks/idle-compact"
    system "python3", "-m", "py_compile", libexec/"hooks/context-guard"
    system "python3", "-m", "py_compile", libexec/"hooks/ctxwarn"
  end
end