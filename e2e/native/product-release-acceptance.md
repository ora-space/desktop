# Windows Release frame and memory measurement

Use a dedicated, interactive Windows test account with its own home and Credential Manager entries. Prepare a Release build and synthetic workflow runs under that account. The product reads the Windows user's home in Release, and its Cloud credentials are scoped to the Windows user and Cloud origin. Keep the product window visible and in the foreground for the measurement. The runner never activates it.

Start the isolated product with WebView2 remote debugging bound to loopback. Use Node 22 or later and start the sampler with the product's PID and WebView2 debug port. Both the executable path and the listener's process ownership are checked. Keep heavy builds and benchmarks serialized with the `Local\Circus2578Bench` mutex in the test session. The runner holds that mutex while collecting samples.

```powershell
.\e2e\native\product-release-acceptance.ps1 -IsolatedTestAccount -DesktopPid 1234 -DebugPort 9229 -Fixture .\synthetic-plan.json -Output .\release-samples.json
```

The JSON plan contains the tested commit in `baseline` and five entries in `rounds`. Each entry supplies at least 24 distinct, prepared product `runIds`, a declared per-run `expectedOutputCount` above 512, and `eventShape` set to `independent_message_ids` or `tool_updates`. The `render` object names one of the round's `runId` values and its node `sessionId`. Use a `selector` inside that conversation's product transcript and expected output `text` unique to that round. If opening a conversation requires UI input, supply an ordered `openConversation` array of objects with a `selector` and optional exact `text`. The plan may include the UTF-8 BOM written by Windows PowerShell 5.1.

The report retains native foreground and process working-set samples, raw browser frame gaps, and the count of gaps greater than 50 ms. A round requires sampled foreground throughout, browser visibility and focus, successful workflows, a rendered DOM result, and a maximum frame gap of 200 ms. A failed round retains the available samples and its first error, with any collection error recorded separately. Working sets may include shared pages. The report's peak is the largest combined sample at one instant.

The plan's declared output count shapes the test workload. Record delivered IDs or tool updates independently to establish the actual per-run count. Full acceptance also requires a known-history transition and real interrupted-node recovery evidence. The frame report does not certify either one.

```powershell
node --test e2e/native/product-release-acceptance.test.mjs
```
