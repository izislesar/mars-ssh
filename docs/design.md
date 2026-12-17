# Mars SSH — Linux MVP

Native Rust desktop application using egui/eframe, alacritty_terminal, and system OpenSSH + portable-pty. SSH profiles are optional and contain no credentials.
The Hosts catalog owns profile selection, filtering and tab navigation only.
The terminal is a full-width binary split tree. Split right / Split below open
a modal bound to the active pane ID and direction. Only a deliberate host choice
or Quick connect commits a split. The same profile is listed last and never
auto-picked. Cancelling leaves the tree and local drafts intact. Every leaf
owns an independent PTY; no server-side tmux is assumed.
Instant typing is an explicit pane-local single-line draft. It sends Unicode text once on Enter, allows Esc to discard, and never modifies a server. The normal terminal sends keystrokes as usual. There is no shell heuristic or remote echo prediction.
Each pane has a reconnect toggle (off by default). Explicit disconnect and clean exit do not reconnect. Abrupt exits on a verified session can schedule bounded retries with backoff and cancellation. All such attempts create a fresh PTY; no input is resent and server state is not restored.
The terminal is the focus visually: a dark inset work surface and a per-pane connection strip; no unrelated UI. Native Wayland/X11 where verifiable.

## 0.6 Station

- Layers: well `#0B1017`, terminal `#0C131D`, catalog `#111923`, panel
  `#141C27`, raised surface `#18212D`. Focus and primary actions are
  `#9EC7FA`; live connection text is green `#82DEA9`. Amber is reserved
  for stars and warnings. Panels use 5–8 point radii and single-pixel rules.
- Live sessions is a local collection of ready saved-host sessions, including
  background tabs. Use Resume to activate a live pane instead of reconnecting.
  The compact selected-host bar keeps Resume when there is no room for both
  connection actions. A wide List places host details and actions at the right.
- The terminal keeps its own canvas, inset pane metadata, history and draft
  controls. Chrome and overlays never change PTY geometry merely to animate a
  transition. Focus mode changes layout intentionally, not session identity.
- Forms, chooser, sign-in and commands share the same surface and accent.
  Settings and Key manager use compact section rules and separate labels from
  values. Bundled fonts retain their existing OFL notices; user-installed font
  overrides remain local. Rendered contrast was checked for body,
  secondary and active text pairings; this is not an accessibility audit.

## 0.5 catalogue and workspace

The gallery renderer is a child module of HostsView. It virtualizes lines of
fixed-height cards, computes one responsive column grid and shares filtering,
selection, search, group commands and keyboard ownership with the list view.
View switching uses distinct scroll IDs and retains the selection by stable ID.
The minimum viewport gets compact cards and a separately toggled host tree.

Workspace view is separate from the pane tree. Focus mode draws only the
active pane and provides a rail (horizontal on compact windows) over a
snapshot of stable pane IDs. Navigation produces a pane intent, not another
session. Split mode keeps the original divider tree and drop targets. An
explicit split command returns from Focus to Split so the new panel is visible.
No change to the SSH execution layer, keyring, credentials, or Alacritty history.

## 0.4 workspace surfaces

Use dark moss surfaces #0E1110 / #151917 and bone lettering #EDECE1.
The active rail, caret and interactive focus share #C1E993. Amber marks
starred hosts. Terminal colors set by an application override our palette.
At 1040 × 548 points of available catalog space, move the footer into a
280-point side inspector. Its contour illustration is decorative, not a
telemetry graph. The compact layout keeps profile actions below the table.
Use a 264 pt rail, 48 pt default rows, 44 pt primary controls and pinned actions.
Only freely redistributable fallbacks ship with the application.

- The sidebar reserves stable columns for the folder, label, count and menu.
  Children follow an inset guide. Short displays use a segmented filter row
  and a shared footer to keep folders visible. Scrolling does not shift rows.
- Empty collections replace unused column headings with a reason and a way
  back. Starred, Recent, group and search have distinct empty states.
- The editor keeps User and Port together and its actions fixed. The sign-in
  dialog uses the same input padding, panel and primary action vocabulary.
  Space and the command list use aligned, focusable key/label pairs.
- Editor travel, its backdrop, the command overlay and dock tint use the
  180 ms transition. The backdrop must never cover the sheet itself.
  Pane focus bars and command hover use 120 ms. Focus, hit targets, divider
  placement and drop labels update immediately. Reduce motion skips easing.
- Compare native captures of Hosts, expanded groups, Starred, empty search,
  the editor opening and closing, the Space menu and the in-session host chooser leading to
  a two-pane session. Check 900 × 640 and 590 × 390 for partial fields or
  unreachable actions. Use synthetic data and a mock prompt for sign-in.
