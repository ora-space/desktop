# Windows Release frame and memory measurement

Use a dedicated, interactive Windows test account with its own home and Credential Manager entries. Prepare a Release build and synthetic workflow runs under that account. The product reads the Windows user's home in Release, and its Cloud credentials are scoped to the Windows user and Cloud origin. Keep the product window visible and in the foreground for the measurement. The runner never activates it.

Start the isolated product with WebView2 remote debugging bound to loopback, and close it after the benchmark. Use Node 22 or later and enter through the PowerShell wrapper with the product's PID and WebView2 debug port. Both the executable path and the listener's process ownership are checked. `-IsolatedTestAccount` declares that the operator has verified account isolation. Keep heavy builds and benchmarks serialized with the `Local\Circus2578Bench` mutex in the test session. The wrapper holds that mutex for the benchmark.

```powershell
.\e2e\native\product-release-acceptance.ps1 -IsolatedTestAccount -DesktopPid 1234 -DebugPort 9229 -Fixture .\synthetic-plan.json -Output .\release-samples.json
```

The JSON plan contains the tested commit in `baseline` and five entries in `rounds`. Each entry supplies at least 24 distinct, pending product `runIds` from the dedicated fixture `projectId`, a declared per-run `expectedOutputCount` above 512, and `eventShape` set to `independent_message_ids` or `tool_updates`.

Set `render.runId` to one of the round's run IDs. For a fresh run use `render.nodeId`, the graph ID of a node that should execute exactly once. Use `render.nodeRunId` when the exact execution ID is already known. The tool obtains `sessionId` from the actual node execution after the run starts. Set `render.selector` to an element in the product transcript (for example, `[data-turn-response] p`) and `render.text` to a unique marker emitted by the synthetic agent for this round. Generate new markers for each benchmark and keep the selected response mounted until it can be sampled. If opening the conversation requires UI input, supply an ordered `openConversation` array of objects with a `selector` and optional exact `text`. The plan may include the UTF-8 BOM written by Windows PowerShell 5.1.

The runner checks that the runs are pending before starting frames. During the frame and working-set interval it polls one project run summary list with a 500 ms delay between checks and samples the rendered marker in the same check. The interval includes workflow startup, any configured UI input, and the tail until a poll observes success and a rendered marker. After frame capture ends and the native end sample arrives, it reads node records once for the chosen run and matches the exact execution's bound session to the observed transcript. The report includes the selected runs' status summaries, observed marker session and timestamp, and resolved run, node execution and session IDs. A marker in a different or ambiguous session invalidates the round.

The report retains native foreground and process working-set samples, raw browser frame gaps, and the count of gaps greater than 50 ms. A passing round requires foreground checks, browser visibility and focus, successful workflows, a matched rendering witness, and a maximum frame gap of 200 ms. A failed round retains available samples and its first error, with any collection error recorded separately. Values from rounds marked `diagnosticOnly` cannot support the frame gate. Native samples bracketing the interval establish coverage. Peaks use only in-interval samples, with the combined peak taken from a single instant. Working sets may include shared pages and describe this instrumented workload. The summary polling and DOM checks also contribute to its measured cost.

The marker establishes delivery to one rendered conversation. Record delivered IDs or tool updates independently on every run to verify counts, ordering, and product message merging. Full acceptance also requires five valid foreground Windows Release rounds, virtual list and known-history transition evidence, and observed interrupted-node recovery with automatic and manual behavior recorded separately. The Node tests use synthetic CDP and native sampler responses to check the tool's boundaries.

```powershell
node --test e2e/native/product-release-acceptance.test.mjs
```
