# Connections and workspace refactor

The desktop interaction reference is Termius's host catalogue and focus/split workflow. Mars stays original and local-first, without importing Termius assets, sync, SFTP or authentication behavior.

- Keep filters, selection and keyboard routing in HostsView. Extract a card renderer, default to the new gallery and preserve the list as an alternate view.
- Extract layout state and pane drawer. A view switch does not remove a pane, replace its draft, re-open SSH or route keyboard events to the wrong pane.
- Refresh the window rhythm, theme, editor and host selector as one interface. Confirm minimum width and local PTY by native captures.
- Test geometry and card actions and preserve the previous SSH/terminal suite. Package exact tracked source and Linux binary. Do not push without a new instruction.
