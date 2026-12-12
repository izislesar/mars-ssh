# Mars SSH — Linux MVP

Native Rust desktop application using egui/eframe, alacritty_terminal, and system OpenSSH + portable-pty. SSH profiles are optional and contain no credentials.
The workspace is a binary split tree. A split creates an independent session or a new connection panel; split and close controls are in the GUI. No server-side tmux is assumed.
Instant typing is an explicit pane-local single-line draft. It sends Unicode text once on Enter, allows Esc to discard, and never modifies a server. The normal terminal sends keystrokes as usual. There is no shell heuristic or remote echo prediction.
Each pane has a reconnect toggle (off by default). Explicit disconnect and clean exit do not reconnect. Abrupt exits on a verified session can schedule bounded retries with backoff and cancellation. All such attempts create a fresh PTY; no input is resent and server state is not restored.
The terminal is the focus visually: charcoal surface, quiet left profile rail and a per-pane connection strip; no unrelated UI. Native Wayland/X11 where verifiable.

## Native UI: Hosts kit refinements

Use one graphite palette for the workspace and default terminal surface:
canvas `#14171C`, panels `#1C2129`, selection `#2B3B50`, accent `#A6CBFA`
and text `#EFF3F9`. Reserve amber for stars and green for live sessions;
explicit terminal colors still take precedence. At 1440 × 900,
the 32 pt Hosts title shares the search field's left edge. Keep the 264 pt
rail, 52 pt rows, 44 pt primary controls and pinned actions. Use the same
monospace face to measure and draw pane aliases. No new fonts are bundled.

- Empty collections replace unused column headings with a reason and a way
  back. Starred, Recent, group and search have distinct empty states.
- The editor keeps User and Port together and its actions fixed. The sign-in
  dialog uses the same input padding, panel and primary action vocabulary.
  Space and the command list use aligned, focusable key/label pairs.
- Editor travel, its backdrop, the command overlay and dock tint use the
  180 ms transition. The backdrop must never cover the sheet itself.
  Pane underlines and command hover use 120 ms. Focus, hit targets, divider
  placement and drop labels update immediately. Reduce motion skips easing.
- Compare native captures of Hosts, expanded groups, Starred, empty search,
  the editor opening and closing, the Space menu and a right-edge drop into
  a two-pane session. Check 900 × 640 and 590 × 390 for partial fields or
  unreachable actions. Use synthetic data and a mock prompt for sign-in.
