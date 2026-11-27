# Audio startup order and failure recovery

Implement the user-requested Android/Windows P0 slice.

- Retry Render APO mapping attachment outside the realtime callback. Publish a
  fully initialized attachment atomically and drain pending callbacks on unlock.
- Carry bounded audio failure reasons on authenticated Route status, preserving
  cleanup, independent authorization and fresh explicit retry.
- Use the shared audio panel for consistent failure guidance and retry actions.
- Validate protocol rejection cases, lifecycle cleanup, and short physical runs
  with applications started before and after CapyIO, plus stop/restart.

Deployment of a changed APO and Android APK requires approval of concrete
artifacts and verified targets under AGENTS.md.

Completed 2026-11-14 within the short-regression scope. Both installations were
explicitly approved. Results and remaining coverage limits are recorded in
[the acceptance report](../../AUDIO_RECOVERY_20261114.md).
