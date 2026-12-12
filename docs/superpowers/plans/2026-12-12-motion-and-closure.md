# Mars SSH: dismissible editor, closable sessions and motion

- Reproduce Escape ignored in the first-host editor and lack of a tab close control.
- Put the editor in a clipped overlay, with a pinned header close button and pinned
  Save/Cancel footer; only the fields scroll. Escape dismisses the editor unless
  a picker is open. Cancelling must not save or push keys to a PTY.
- Make opened terminal tabs directly closable. Closing a parked tab leaves the
  current session intact; closing the last one returns to Hosts.
- Animate editor slide, section/tab changes, split changes, statuses and lightweight
  list feedback. Animate paint, not PTY grid size or keyboard dispatch. Provide a
  reduction switch and deterministic animation tests.
- Exercise narrow/wide layouts, active and parked close, quick reopen, Escape and
  buffer/transport regressions. Build and verify the release archive.
