# Host setup

These scripts make the host changes in [Stage 2](../../docs/implementation/build-plan/stage-2-sandbox.md#host-setup) and [Stage 3](../../docs/implementation/build-plan/stage-3-coding-agent.md#1-fix-docker-access). They need root, so the maintainer reviews and runs them; Claude doesn't. Each one has `check`, which changes nothing, plus a way to apply and undo the change. Run `check` after applying.

## Stage 2: sandbox

Set two values first: `OPERATOR`, your everyday account, and `QDATA`, quarry's folder on the btrfs filesystem (the runbook's default is `/srv/quarry-data`).

| Order | Command | Runbook step |
|---|---|---|
| 1 | `sudo scripts/host/check-accounts.sh "$OPERATOR"`, then fix anything it reports | 1 to 4, 6 |
| 2 | `sudo scripts/host/scratch-options.sh apply "$(findmnt -no TARGET --target "$QDATA")"` | 5 |
| 3 | `sudo scripts/host/quota-slots.sh apply "$QDATA"` | 5 |
| 4 | `sudo scripts/host/egress.sh apply` | 8, changed |
| 5 | `scripts/sandbox/stage-intake.sh PATH/TO/polyfetch`, as yourself | 4 |
| 6 | In `sudo machinectl shell quarry@`: `/home/quarry-intake/stage2/load-image.sh`, then `/home/quarry-intake/stage2/verify.sh "$QDATA"` | checklist |

Step 2 edits `/etc/fstab` after saving a copy beside it. Step 3 turns on btrfs simple quotas for the whole filesystem. Step 4 loads only the `quarry_egress` table, from its own service, and records the other tables first, so `check` can confirm they're unchanged. It also shows whether Docker and Tailscale are still running.

`verify.sh` saves its report in `/home/quarry-export/reports`, which you can read once you're in the `quarry-review` group (step 1).

`quarry-harness.service` is a draft of the runbook's service unit, for Stage 3. Don't install it yet.

## Stage 3: Docker access

The maintainer's account leaves the `docker` group, which gives root access without a password. The model server becomes a system service first, so chat keeps working.

| Order | Command |
|---|---|
| 1 | `sudo docker rm -f quarry-vllm`, if the old script's container is running |
| 2 | `sudo scripts/host/model-server.sh install PATH/TO/models "$OPERATOR"` |
| 3 | `scripts/serve-qwen.sh start`, then `sudo scripts/host/model-server.sh check` and a chat |
| 4 | `sudo scripts/host/docker-group.sh apply "$OPERATOR"`, then reboot |
| 5 | `sudo scripts/host/docker-group.sh check "$OPERATOR"` |

`model-server.sh` installs `quarry-vllm@.service` (modes `bf16`, `fp8`, `bf16-trial`, `fp8-trial`), its start script in `/usr/local/libexec`, and `quarry-vllm-proxy.socket` and `.service`, which pass `127.0.0.1:8000` to vLLM's socket file, plus `/etc/sudoers.d/quarry-vllm`, which lets the operator start and stop each mode without a password and allows nothing else. Nothing starts at boot. `uninstall` removes them, and `docker-group.sh undo` puts the account back in the group.
