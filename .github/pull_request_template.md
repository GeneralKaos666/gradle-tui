## Summary

<!-- What changed, and why. Link the issue this closes. -->

Closes #

## Testing

<!-- How did you verify the change? For TUI changes, describe or screenshot what you saw. -->

- [ ] `cargo fmt --all --check`
- [ ] `cargo clippy --all-targets --all-features -- -D warnings`
- [ ] `cargo test`
- [ ] Manual TUI check

## Checklist

- [ ] Behavior changes have tests
- [ ] README and design spec updated if user-visible behavior changed
- [ ] No new dependency without a stated reason
- [ ] Nothing is written into the target project beyond Gradle's own output
- [ ] The change is focused and unrelated refactors are split out
