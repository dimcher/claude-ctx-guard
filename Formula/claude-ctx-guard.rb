class ClaudeCtxGuard < Formula
  desc "Smart auto-compaction hooks for Claude Code"
  homepage "https://github.com/dimcher/claude-ctx-guard"
  url "https://github.com/dimcher/claude-ctx-guard/archive/refs/heads/main.tar.gz"
  version "0.1.0"
  head "https://github.com/dimcher/claude-ctx-guard.git", branch: "main"

  depends_on "python@3"

  def install
    # Install hook scripts
    (libexec/"hooks").mkpath
    %w[idle-compact context-guard context-guard-filter ctxwarn
       mlx-signal-collector calibrate-thresholds health-dashboard].each do |hook|
      (libexec/"hooks"/hook).write(File.read("hooks/#{hook}"))
      chmod 0755, libexec/"hooks"/hook
    end

    # Install utility scripts
    %w[install.sh update.sh sync.sh].each do |script|
      bin.install script => "claude-ctx-guard-#{script.sub('.sh', '')}"
      chmod 0755, bin/"claude-ctx-guard-#{script.sub('.sh', '')}"
    end

    # Install tests
    (libexec/"tests").mkpath
    Dir["tests/*.py"].each { |f| (libexec/"tests"/File.basename(f)).write(File.read(f)) }
  end

  def post_install
    hooks_dir = Pathname.new(ENV["HOME"])/".claude/scripts/hooks"
    state_dir = Pathname.new(ENV["HOME"])/".claude/context-guard"
    signals_dir = state_dir/"signals"

    # Create directories
    [hooks_dir, state_dir/"spill", signals_dir, hooks_dir/".ctxwarn-state"].each(&:mkpath)

    # Symlink hooks into user's hooks directory
    Dir[libexec/"hooks/*"].each do |hook|
      target = hooks_dir/File.basename(hook)
      target.unlink if target.exist?
      target.make_symlink(hook)
    end

    ohai "Hooks installed to #{hooks_dir}"
    ohai "Run 'claude-ctx-guard-install' for interactive setup (settings.json merge, MLX, etc.)"
    ohai "Or manually add hook entries to ~/.claude/settings.json"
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