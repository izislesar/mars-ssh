# Mars SSH Hosts workspace implementation plan

> Implement with test-first module boundaries. Existing SSH server behavior is not changed.

- [ ] Extend the profile library with required aliases, flat groups, favorites, successful login timestamps and old-schema migration.
- [ ] Add safe identity discovery and explicit OpenSSH authentication selection.
- [ ] Implement the design-kit Hosts surface and licensed user-supplied font overrides.
- [ ] Add workspace tabs, edge drop targets, swapping existing pane IDs and focus-scoped Space commands.
- [ ] Keep retries in the same pane; never replay input or store passwords.
- [ ] Verify profile migration, tab/pane behavior, command routing, demo mode, and ordinary SSH transport with local fixtures.
