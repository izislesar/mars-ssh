# Mars SSH implementation plan
> For agentic workers: use test-driven-development and verify the app through its actual launch path.

- [ ] Build/test independently: OpenSSH/PTY, terminal display/input, local draft, profile/reconnect policies, and layout/GUI components.
- [ ] Integrate modules with separate state per pane; no text in logs; no reusing old command queues.
- [ ] Test the local draft against a PTY and test fragmented terminal output, run real SSH to localhost if available, then exercise the application under a virtual display.
- [ ] Package source and verified Linux build with startup instructions and clearly state limits.
