require "digest"
require "fileutils"

class ContextGuard < Formula
  desc "Smart auto-compaction hooks for Claude Code"
  homepage "https://github.com/dimcher/context-guard"
  url "https://github.com/dimcher/context-guard/archive/refs/tags/vVERSION.tar.gz"
  sha256 "SHA256_OF_THE_TAG_TARBALL"
  head "https://github.com/dimcher/context-guard.git", branch: "master"

  bottle do
    rebuild 1
    sha256 cellar: :any_skip_relocation, arm64_golden_gate: "50b805d6abd341b046cdeb9a080ce654e809b46e28e6ec97c06eaf19ee1a7ca6"
  end

  depends_on "rust" => :build

  HOOK_MODULES = %w[ctx_guard_config.py ctx_guard_settings.py ctx_guard_trim_check.py
                    ctx_guard_compact_points.py ctx_guard_log.py ctx_guard_hook.py
                    ctx_guard_transcript.py ctx_guard_recall.py
                    ctx_guard_recall_scan.py ctx_guard_recall_vectors.py ctx_guard_redact.py].freeze
  HOOK_SCRIPTS = %w[idle-compact context-guard context-guard-filter ctxwarn bash-budget output-budget
                    calibrate-thresholds health-dashboard context-base ctx-status ctx-statusline session-snapshot
                    recall].freeze
  HOOK_TOOLS = %w[context-guard-config].freeze

  def install
    (libexec/"hooks").mkpath
    HOOK_SCRIPTS.each do |hook_name|
      (libexec/"hooks"/hook_name).write(File.read("hooks/#{hook_name}"))
      chmod 0755, libexec/"hooks"/hook_name
    end

    HOOK_MODULES.select { |mod| File.exist?("hooks/#{mod}") }.each do |mod|
      (libexec/"hooks"/mod).write(File.read("hooks/#{mod}"))
      chmod 0644, libexec/"hooks"/mod
    end

    HOOK_TOOLS.each do |tool|
      (libexec/"hooks"/tool).write(File.read("hooks/#{tool}"))
      chmod 0755, libexec/"hooks"/tool
    end

    install_compiled
    bin.install_symlink libexec/"compiled/ctx-guard-cli" => "ctx-guard"
    HOOK_TOOLS.each { |tool| bin.install_symlink libexec/"compiled"/tool }

    (libexec/"VERSION").write("v#{version}\n")
    (libexec/"bin").install "bin/shrink", "bin/claude-roomy"
    bin.install_symlink libexec/"bin/claude-roomy"

    (libexec/"dashboard/dist").mkpath
    (libexec/"dashboard/vendor").mkpath
    %w[server.py index.html dist/main.js dist/main.js.map vendor/chart.umd.js].each do |file|
      (libexec/"dashboard"/file).write(File.read("dashboard/#{file}"))
      chmod 0644, libexec/"dashboard"/file
    end

    # Install utility scripts
    %w[install.sh update.sh].each do |script|
      bin.install script => "context-guard-#{script.sub('.sh', '')}"
      chmod 0755, bin/"context-guard-#{script.sub('.sh', '')}"
    end

    (libexec/"desktop").install "desktop/com.ctxguard.tray.plist" if File.exist?("desktop/com.ctxguard.tray.plist")

    # Install /ctxGuard skill
    (libexec/"skills/ctxGuard").mkpath
    if File.exist?("skills/ctxGuard/SKILL.md")
      (libexec/"skills/ctxGuard/SKILL.md").write(File.read("skills/ctxGuard/SKILL.md"))
      chmod 0644, libexec/"skills/ctxGuard/SKILL.md"
    end
    (libexec/"skills/ctxGuard").install "scripts/shipped-skills.sha256" if File.exist?("scripts/shipped-skills.sha256")

    # Install tests
    (libexec/"tests").mkpath
    Dir["tests/*.py"].each { |f| (libexec/"tests"/File.basename(f)).write(File.read(f)) }
    (libexec/"tests/fixtures").mkpath
    Dir["tests/fixtures/*.json"].each { |f| (libexec/"tests/fixtures"/File.basename(f)).write(File.read(f)) }
  end

  def compiled_names
    File.readlines("scripts/rust-binaries.list", chomp: true).map(&:strip).reject(&:empty?)
  end

  def install_compiled
    system "cargo", "build", "--release", "--locked"
    compiled_names.each { |name| (libexec/"compiled").install "target/release/#{name}" }
  end

  def installed_compiled
    Pathname.glob(libexec/"compiled"/"*")
  end

  def settings_tool
    libexec/"compiled/ctx-guard-settings"
  end

  def kept_hook_names(hooks_dir, manifest_file)
    manifest = hook_manifest(manifest_file)
    HOOK_SCRIPTS.select do |name|
      target = hooks_dir/name
      (target.exist? || target.symlink?) && !hook_replaceable?(target, libexec/"hooks"/name, manifest)
    end
  end

  def write_settings(settings_file, hooks_dir, manifest_file)
    ENV["CTX_GUARD_KEEP_HOOKS"] = kept_hook_names(hooks_dir, manifest_file).join(" ")
    system settings_tool.to_s, settings_file.to_s, hooks_dir.to_s, ""
  end

  def link_compiled(scripts_bin, manifest_file)
    manifest = hook_manifest(manifest_file)
    installed_compiled.each { |binary| link_hook(binary, scripts_bin, manifest) }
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
    resolved.include?("/context-guard/") && resolved.include?("/libexec/")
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

  def shipped_skill_shas(skill_src)
    list = skill_src.dirname/"shipped-skills.sha256"
    return [] unless list.exist?

    list.read.lines.reject { |line| line.start_with?("#") }.filter_map { |line| line.split.first }
  end

  def shipped_skill_copy?(target, skill_src)
    target.file? && !target.symlink? && shipped_skill_shas(skill_src).include?(Digest::SHA256.file(target).hexdigest)
  end

  def link_skill(skill_src, skills_dir, manifest_file)
    skill_target = skills_dir/"SKILL.md"
    unless hook_replaceable?(skill_target, skill_src, hook_manifest(manifest_file)) ||
           shipped_skill_copy?(skill_target, skill_src)
      opoo "#{skill_target} is not ours; left as is"
      return
    end
    skills_dir.mkpath
    skill_target.unlink if skill_target.exist? || skill_target.symlink?
    skill_target.make_symlink(skill_src)
    ohai "/ctxGuard skill installed at #{skills_dir}"
  end

  def post_install
    hooks_dir = Pathname.new(ENV["HOME"])/".claude/scripts/hooks"
    state_dir = Pathname.new(ENV["HOME"])/".claude/context-guard"
    signals_dir = state_dir/"signals"
    settings_file = Pathname.new(ENV["HOME"])/".claude/settings.json"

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

    link_compiled(scripts_bin, state_dir/"rust-binaries.sha256")
    link_hook(libexec/"dashboard", scripts_bin.dirname, {})

    link_version_file(Pathname.new(ENV["HOME"])/".claude/scripts/VERSION")

    unless write_settings(settings_file, hooks_dir, state_dir/"installed-hooks.sha256")
      opoo "settings.json was not changed: it does not parse as JSON. Fix it, then run 'brew postinstall context-guard'"
      return
    end

    ohai "Hooks installed and wired into settings.json"

    # Install /ctxGuard skill (opt-out via CONTEXT_GUARD_SKIP_SKILL=1)
    unless ENV["CONTEXT_GUARD_SKIP_SKILL"] == "1"
      skill_src = libexec/"skills/ctxGuard/SKILL.md"
      skills_dir = Pathname.new(ENV["HOME"])/".claude/skills/ctxGuard"
      link_skill(skill_src, skills_dir, state_dir/"installed-skill.sha256") if skill_src.exist?
    end

    ohai "Run 'context-guard-config show' to review thresholds, or 'context-guard-config wizard' to customize."
    ohai "Restart Claude Code to activate."
  end

  def caveats
    <<~EOS
      Before `brew uninstall context-guard`, take the hooks out of settings.json:
        #{opt_libexec}/compiled/ctx-guard-settings --remove ~/.claude/settings.json
      Hooks set up by this version skip quietly when their script is gone. Hooks set up by
      older versions block every prompt and Read once the files are deleted.

      The /ctxGuard skill link at ~/.claude/skills/ctxGuard/SKILL.md breaks after uninstall.
      Remove the link (only the link; leave a SKILL.md of your own in place):
        [ -L ~/.claude/skills/ctxGuard/SKILL.md ] && rm ~/.claude/skills/ctxGuard/SKILL.md
    EOS
  end

  def merged_settings
    settings = testpath/"settings.json"
    system settings_tool, settings, testpath/"hooks", ""
    settings.read
  end

  test do
    assert_predicate libexec/"hooks/idle-compact", :exist?
    assert_predicate libexec/"hooks/context-guard", :exist?
    assert_predicate libexec/"hooks/ctxwarn", :exist?
    assert_predicate libexec/"hooks/bash-budget", :exist?
    assert_predicate libexec/"hooks/output-budget", :exist?
    assert_predicate libexec/"desktop/com.ctxguard.tray.plist", :exist?
    assert_predicate installed_compiled.size, :positive?
    installed_compiled.each { |binary| assert_predicate binary, :executable? }
    assert_match "ctxwarn", merged_settings
  end
end