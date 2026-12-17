# Station interface
Keep egui 0.33, OpenSSH and Alacritty terminal. Give the app three clear layers: graphite chrome, blue-black library, near-black terminal. Use cool blue for focus/primary action, green only for live connections. Keep existing typography and introduce a small shared design vocabulary for section labels, rules and dialog frames.
- Preserve the host library's actions and focus, refresh both layouts, and surface live sessions as a filter in the tree. Never turn a compact Resume action into a new connection.
- Restyle tabs, footer, split toolbar, Focus rail, sheet and chooser; use stable IDs and never animate PTY geometry.
- Check responsive geometry and contrast, then the native window at two sizes. Exercise real local demo panes and compare idle redraws. No changes to the shell protocol, profile schema or credentials.
