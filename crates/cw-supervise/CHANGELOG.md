# Changelog

## Unreleased

### Fixed

- On macOS, `Outcome::swept` is `true` after an `EPERM` from the group sweep when a
  membership snapshot confirms that the exited leader was the sole member and the leader
  is reaped. Additional members or an inconclusive probe leave a refused sweep unverified.
