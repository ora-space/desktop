# Synthetic Release fixture and evidence capture

Run the product only in the dedicated Windows account or interactive VM described in [the frame procedure](product-release-acceptance.md). If using a VM, record display refresh rate, software rendering and remote desktop status. Collect a separate foreground idle control before the workload. Close the product after evidence collection to retire the debug port.

## Fixture data

The fixture module emits ACP `session/update` notifications with two text chunks for each distinct message ID. The named presets contain 544 IDs for throughput, live and recovery, or 10,240 IDs for history. Each case uses a different prefix.

```powershell
node e2e/native/product-release-fixture.mjs throughput round1-lane01 synthetic-acp-session lane01.jsonl
```

Use these notifications with the dedicated synthetic ACP provider after the actual ACP session ID is known. Wrap notifications in the provider's existing `agent/acp` envelope, let the provider service successive updates and send its normal turn completion. The module supplies data only. It does not install a plugin, create a project, or launch the product. Prepare five sets of at least 24 pending runs in a fixture project, with fresh prefixes and a known graph node per lane. For a controlled failure, use the fixture provider's failure or cancellation mode independently of these five sets.

## Session delivery

Collect completed workflow replay outside the frame window. Give the capture plan one entry per lane and let the script resolve the synthetic session from actual project, run and node records. The report preserves the IDs, receipt time, history position and source without exporting message bodies.

```json
{
  "sessions": [{
    "projectId": "fixture-project",
    "runId": "fixture-run",
    "nodeId": "fixture-agent-node",
    "phases": [{"prefix": "round1-lane01", "count": 544, "source": "history"}]
  }]
}
```

```powershell
.\e2e\native\product-release-acceptance.ps1 -IsolatedTestAccount -SessionEvidence -DesktopPid 1234 -DebugPort 9229 -Fixture .\session-plan.json -Output .\session-evidence.json
```

For the history-to-live case, use one plan entry with the known synthetic `sessionId` and two phases in order. Seed 10,240 recorded IDs using the history prefix, start a new turn in that same session, and open the capture while the new turn is active and before it emits the 544 live IDs. Use a start delay in the synthetic provider to give the follower time to attach. Require the history prefix with `source: "history"` and the live prefix with `source: "live"`. Recorded history must have replay timestamps and strictly increasing history positions. Live chunks must have neither field, since pending replay can already have history positions. The verifier checks ordered IDs, both live chunks per ID in order, and a successful turn terminal after the last message. It checks both the merged and split history representations against the fixture text. The WebView exports only the part classification. Report completed-workflow capture as replay evidence.

## Product observations

For the history case, capture the real transcript near the old range, at the history-to-live boundary, and at the live tail. Record the session ID, first and last visible expected IDs, whether each two-chunk message merged, and how the mounted rows changed when scrolling. For recovery, retain the interrupted node's run and execution IDs, visible text and state before and after, the event time, and whether the app recovered automatically or an operator clicked the actual recovery control. Match those observations to the report's attempt and retry records. Keep failed and retried rounds for diagnosis and recovery evidence. Session captures verify transport and replay. Screenshots and operator records establish visible rendering and recovery behavior.
