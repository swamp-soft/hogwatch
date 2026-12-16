# Coordinate workers with the local queue

[Home](../README.md) · [Worker instructions](../agents/AGENTS.md) · [Monitoring](MONITORING.md) · [Queue protocol](REFERENCE.md#agent-workspace-and-local-queue)

Use the queue when several workers share a machine. Hogwatch estimates capacity, records claims and checks leases. You decide which job to start and which processes it owns. A claim never starts an executable.

## Check before adding work

```sh
hogwatch-tui --agents --with-queue --no-sensors --top 1
hogwatch-tui --queue status --cores 2 --memory-mib 4096
```

Look at `estimate.slots` for the requested budget. The separate `slots` fields help compare CPU-only and GPU workloads.

| Field | What must fit |
| --- | --- |
| `slots.cpu` | Logical CPU cores and available RAM |
| `slots.gpu` | GPU utilization and dedicated VRAM |
| `slots.combined` | Both pairs, limited by the smaller count |

A zero means there is no estimated space. **`null` means unknown.** A CPU-only request also previews a reference GPU load. Only requirements you explicitly request affect admission. A job that needs GPU data should wait if those readings are missing.

## Try the terminal workflow

1. Start `hogwatch-tui --agent-view` or press **F5**. Press **Tab** to focus tasks.
2. Use **[** and **]** to compare profiles or **g** to switch the GPU preset. Choose a budget that reflects the work.
3. Press **a** to add a waiting task. **Tab** moves through the fields and **Enter** saves.
4. Select a waiting task and press **e** or **F2** to edit it. To remove a test task, press **Delete** and review before confirming with **Y**.

Only waiting rows can be edited or deleted. A claimed row belongs to the worker until it finishes, releases or expires. Pausing the display leaves lease clocks running.

## Run one task with a lease

Use a short, non-sensitive task name. The next commands create and inspect a local queue entry.

```sh
hogwatch-tui --queue add checks --cores 2 --memory-mib 4096
hogwatch-tui --queue status
```

Copy the numeric `id` from that row. Replace `ID` below with the actual value. Claim only the task you reviewed.

```text
hogwatch-tui --queue claim checks --id ID --worker builder --ttl 300
```

Require exit **0** and a valid claim receipt before starting work. Record `task`, `lease` and `expires_unix_ms`. Replace `N` with that lease number. Renew before expiry. Use actual progress when available.

```text
hogwatch-tui --queue renew checks --lease N --progress 50
hogwatch-tui --queue finish checks --lease N
```

**Choose one ending.** Finish removes completed work. Use `hogwatch-tui --queue release checks --lease N` to return unfinished work to the tail. If you only created a waiting test task, use `hogwatch-tui --queue delete checks --id ID` instead.

| Exit | What to do |
| --- | --- |
| 0 | Inspect the response. A successful status request can still show zero slots. |
| 1 or 2 | Check the reported storage, sampling or argument error. |
| 3 | Wait for capacity or work. |
| 4 | Refresh missing or stale capacity data. |
| 5 | Refresh the row. The task may have changed, expired or been taken. |

Claims are advisory. Expiration cannot stop an old worker. If renewal fails, pause new work and reconcile existing processes before retrying. Keep Windows, WSL and remote hosts on their own queues.

## Hand off to a coding agent

```sh
hogwatch copy-agent-prompt --print --portable
hogwatch-tui --agent-guide
```

Omit `--print` to copy the prompt. Omit `--portable` to include the local executable path. Ask each worker to verify its assignment and live processes before making changes. In Pirogue, `piro lane notify` updates a terminal's status independently of the claim.

For bounded process-tree totals, add `--roots PID1,PID2` to `--agents`. Replace the placeholders with up to 64 distinct positive PIDs. A child belongs to the nearest requested ancestor. Missing or reused PIDs stop contributing for that stream. Check `state`, `gpu_partial` and `vram_partial` before using the totals.
