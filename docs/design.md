# Mars SSH — Linux MVP

Native Rust desktop application using egui/eframe, alacritty_terminal, and system OpenSSH + portable-pty. SSH profiles are optional and contain no credentials.
The workspace is a binary split tree. A split creates an independent session or a new connection panel; split and close controls are in the GUI. No server-side tmux is assumed.
Instant typing is an explicit pane-local single-line draft. It sends Unicode text once on Enter, allows Esc to discard, and never modifies a server. The normal terminal sends keystrokes as usual. There is no shell heuristic or remote echo prediction.
Each pane has a reconnect toggle (off by default). Explicit disconnect and clean exit do not reconnect. Abrupt exits on a verified session can schedule bounded retries with backoff and cancellation. All such attempts create a fresh PTY; no input is resent and server state is not restored.
The terminal is the focus visually: charcoal surface, quiet left profile rail and a per-pane connection strip; no unrelated UI. Native Wayland/X11 where verifiable.
