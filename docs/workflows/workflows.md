# Workflows

English | [中文](workflows.zh.md)

A workflow is an editable agent orchestration graph with an editable draft and immutable published
snapshots. Definitions are owned by `crates/application/src/workflow`, persisted by `ora-db` and
edited in `packages/app-shell/src/features/workflow-editor`. Executing a snapshot is described in
[Workflow runs](workflow-runs.md); Loop and Iteration containers in
[Loops and iterations](loops-and-iterations.md).

## Definitions and versions

`Workflow` (`workflows`) holds the stable identity: name, published snapshot pointer and audit
fields. `WorkflowSnapshot` (`workflow_snapshots`) owns the versioned React Flow graph. Read models
keep graph data out of lists, and the library lists newest first.

- Every workflow has exactly one draft snapshot, created with the workflow. The draft is a
  workspace: `updateDraft` changes its graph in place without a new row.
- **Publish** copies the draft into a new immutable snapshot and always activates it
  (`workflows.published_snapshot_id`), making it the version future runs use. A published
  snapshot's `updated_at` stays `NULL`.
- **Rollback** copies a historical snapshot's graph into the draft without changing the published
  pointer.
- **Activate** switches the published pointer to another snapshot and syncs its graph into the
  draft.
- **Delete snapshot** removes a published snapshot but refuses the draft, the active version and any
  snapshot a run references (`SnapshotInUse`). Workflow deletion refuses active runs or unsettled teardown;
  otherwise it archives stopped runs, retains referenced snapshots and soft-deletes unreferenced snapshots.
- **Duplicate** creates a new identity and draft from the source's current draft, without published
  snapshots, the active pointer or runs.

Versions are strings. The draft is the reserved `"draft"`. Published versions are user-provided
(non-blank, at most 128 bytes, a single URL path segment, not `.` or `..`) or derived as
`v{timestamp_millis}` from the application clock, with a numeric suffix on a same-millisecond
collision. A partial unique index prevents duplicate visible versions per workflow, so a deleted
version name can be reused.

Operations: `createWorkflow`, `getWorkflow`, `listWorkflows`, `updateWorkflow` (rename),
`deleteWorkflow`, `getDraft`, `updateDraft`, `publishWorkflow`, `rollbackWorkflow`,
`activateWorkflow`, `listVersions`, `getVersion`, `getWorkflowSnapshot`, `deleteSnapshot` and
`analyzeWorkflow`. Files are exchanged through the native `write_workflow_export` and
`read_workflow_import` commands; packaged workflows arrive as [workflow packages](../plugins/workflow-packages.md).

## Graph storage

The `graph` column stores the complete React Flow document. Saving a draft stores it as an opaque
string, so an unfinished canvas can be kept. Publishing runs the same executable-graph parse as run
creation over the entry-reachable subgraph (see [the run engine](../../crates/application/src/workflow_run/engine/README.md)):
a reachable node whose configuration the parser rejects fails publish with
`workflow_run_graph_parse` and creates no snapshot, while spare nodes off that path may stay
incomplete. Run creation parses the frozen snapshot again.

### Failure branches and compatibility

Enable **Route execution failures to a failure branch** on an Agent or Script node, then connect its
failure port. A successful attempt follows the normal output. An execution failure follows the
failure port after any applicable automatic retries. The failed node is shown as **Failure handled**.
Cancellation, restart interruption, and errors detected before execution keep their existing behavior.
The failure path can use `errorType`, `errorMessage`, and any collected Script system outputs.

Saving a graph with a failure branch uses the v3 document wrapper. To return to an older build,
restore a compatible backup or remove the routes, save and activate compatible versions, and
delete the remaining v3 versions and their runs in the newer build. A database with a live v3 draft,
published version, or run snapshot blocks downgrade before the older build can open the graph.

### Loading in the editor

Every load path (draft hydration, version preview, export and the run view) parses through one
shared boundary in `@ora/workflow-runtime`, `parseWorkflowGraphWithReport`:

- Nodes that are not usable records, or whose `data.kind` is outside `WORKFLOW_NODE_KINDS`, are
  dropped together with the edges that referenced them. The editor reports the count and kinds
  ("Skipped 1 nodes this version cannot render (router)"); read-only views drop silently.
- Legacy `prompt` and `model` nodes are upgraded to `agent` before the kind check.
- Dropping happens on read and never rewrites stored bytes, so a published snapshot keeps the
  original and rollback or re-import restores skipped nodes. The draft does change, because the next
  autosave writes the normalized graph.
- Presentation geometry is restored in memory: invalid coordinates get deterministic positions in
  their scope, container bounds fit their children, unusable edges are omitted, missing or duplicate
  edge ids are replaced, invalid viewports fall back to the origin, and cyclic or dangling visual
  parents are detached without changing `data.containerId`. Run analysis still uses the original
  frozen graph, so recovery never hides structural errors.
- Agent configuration is projected safely: missing or mistyped values display as empty placeholders
  and no executor or model is invented. Frozen snapshots are never rewritten.
- An unexpected render failure is isolated to the workflow pane, which offers a return action while
  the sidebar stays usable.

`deno run -A scripts/repair_workflow_snapshots.mjs --database <path>` previews layout repairs of
active drafts that no run or published version references; `--apply` applies them after a complete
SQLite backup. Published and run-referenced snapshots are never modified, and ambiguous ownership is
reported instead of changed.

## Canvas clipboard

Select several nodes with Shift-, Ctrl-, or Cmd-click, or box selection in Pointer mode. Use the canvas menu or
Ctrl/Cmd+X, Ctrl/Cmd+C and Ctrl/Cmd+V to cut, copy and paste. Cut and paste can each be undone in
one step. Focus the canvas or a node to cut with the keyboard. In a text field, Ctrl/Cmd+Z undoes
text edits. Canvas notes are excluded from cut and copy.

A pasted group keeps its relative layout, internal connections and internal variable references,
with fresh node and connection IDs. Reconnect links to the rest of the workflow as needed. A
selected Loop or Iteration includes its members. To paste a member on its own, use its original
region. Activating a historical version clears a selection from that workflow if it depends on a
region outside the selection. Start stays in place during a cut (showing a toast notice), and
pasting keeps the single Start required per scope.

Within the same workflow, references to nodes outside the selection are preserved. When pasting
into another workflow, Start references point to the destination's Start, and built-in system
variables carry over. References to other nodes outside the selection and to workflow-defined
globals are cleared even if the destination has a matching ID or name. Rebind the empty selectors
and template references flagged by validation before running. On reachable Output nodes, any
binding with a non-blank name must have a valid selector (the first two segments non-empty) or
publish and run creation fail with `workflow_run_graph_parse`; blank-named bindings without a valid
selector are skipped, and an Output with no configured bindings emits an empty string at
runtime.

## Node kinds

| Kind               | Role                                                                                             |
| ------------------ | ------------------------------------------------------------------------------------------------ |
| `start`            | The entry; declares typed Start inputs and the default run instruction                           |
| `agent`            | Prompts an agent session, see [Workflow runs](workflow-runs.md#agent-nodes)                      |
| `script`           | Runs a local Python, JavaScript, Bash, or PowerShell script (inline or workspace file)           |
| `condition`        | IF / ELSE IF / ELSE branching on typed comparisons                                               |
| `aggregator`       | Passes the first assigned of several branch outputs through as one variable                      |
| `output`           | Builds the run's result object; reachable named bindings require a valid variable selector       |
| `loop`, `loopExit` | Feedback containers and their explicit exit, see [Loops and iterations](loops-and-iterations.md) |
| `iteration`        | Foreach container over an array                                                                  |

The editor catalog also contains `tool`, `junction`, `human` and `subflow`. The run engine does not
execute them: a reachable one fails publish or run start.

Executable Loop graphs use `schemaVersion: 2`; flat snapshots keep their original decoder behavior.

### Script nodes

Install the selected interpreter on the host. On Windows, Bash requires a native Windows Bash
such as Git for Windows. Desktop discovers the Git installation through its `cmd/git.exe`
entry on PATH. WSL's launcher uses a separate filesystem namespace and process tree and is
unsupported for these local script nodes.

`data.scriptConfig` configures a local script attempt (`runtime`: `"python" | "javascript" | "bash" | "powershell"`, `source`: inline `code` or workspace-relative `workspaceFile`, `inputs`, `outputs`, `timeoutMs`, `workingDir`, `env`, and opt-in `retry`, disabled by default). Each attempt runs in the run's resolved workspace directory with a minimal host environment allowlist, passes resolved inputs via `ORA_INPUTS_FILE`, and reads declared structured outputs strictly from `ORA_OUTPUT_FILE` (with no `stdout` JSON fallback). On every attempt exit (success, failure, timeout, or cancellation), the host terminates the entire process group / Windows Job and confirms tree exit while draining pipes under the attempt deadline. Workflows carry a host-written, non-editable `origin` (`local`, `file_import`, `package_import`, `marketplace`, `unknown`); copies and published snapshots inherit it. Any non-`local` workflow (including pre-upgrade `unknown` rows, which stay fail-closed) containing `script` nodes requires explicit interactive confirmation before execution across start, restart, resume, and debug recompute. Confirmations are persisted per `(workflow_id, node_id, fingerprint)` binding the exact script content (`inline` text or `workspaceFile` path and file bytes) and execution configuration (`runtime`, `args`, `inputs`, `workingDir`, `env`, `timeoutMs`, `retry`, `executionProfile`), so any later edit invalidates prior confirmation.

For non-local workflows, a `workspaceFile` must be valid UTF-8 and at most 64 KiB so its full contents can be reviewed. Each attempt runs a private copy of the confirmed bytes. `ORA_SCRIPT_PATH` holds the original file path. Files created or modified by an upstream node cannot run without a matching confirmation. Non-local workflows, including those with unknown origin, must remove all custom variables from node `scriptConfig.env` before running. Pass business parameters through `scriptConfig.inputs`. Import and save preserve these declarations. Confirmation covers only the entry script. Other files it loads during execution can change independently.

In the editor, use **Run node** to try the current script draft with JSON mock inputs. Select a
workspace to use a workspace file or working subdirectory. Inline scripts without a selected
workspace run with a temporary working directory, with the same filesystem permissions as Desktop.
Imported workflows and workflows with unknown origin can try inline code only, and their
script nodes cannot declare custom environment variables. To update output definitions, sync a fresh result. Sync
adds eligible fields and corrects types while keeping fields absent from this sample.

### Variable aggregator

`data.aggregatorConfig.variables` is an ordered list of root selectors `["nodeId", "root"]`. The
first **assigned** candidate in declaration order passes through unchanged as `{agg}.output`;
assigned means the key exists in the pool, so `null`, `false`, `0`, `""`, `[]` and `{}` all count.
If none is assigned the run fails with `aggregator_no_match`. Every candidate must be produced by a
static transitive predecessor (sibling branches qualify) or be a global, and all candidates share
one declared type. The node never reads Condition decisions; branch selection is expressed by the
existing branch projection plus pool facts. Groups, nested paths and type coercion are not supported.

## Nodes excluded from execution

Authors can keep spare nodes and connected groups beside the execution path. Drafts, snapshots,
rollback and import/export keep the complete canvas; execution derives an entry-reachable subgraph
from the frozen snapshot without rewriting it.

- Root reachability starts at Start; active Loops use their child Start and active Iterations their
  entry edges. Every member of an unused container is excluded. Static analysis follows every
  Condition outlet; runtime branch selection is separate.
- Spare nodes never enter scheduling, variable pools or role and Skill preparation, and create no
  node run or session. An edge from a spare node into an active node is excluded so it cannot block
  a join, and an active node that references a spare output fails validation. Reconnecting a node
  restores normal validation.
- Document-wide checks still reject duplicate ids, dangling edges, invalid ownership and illegal
  cross-scope edges.
- `analyzeWorkflow` drives the editor's "Excluded from execution" badges and count and the run
  overview. Unrecognized kinds are reported separately because loading already dropped them.
  Membership is derived from topology, never persisted, and analysis results are bound to document
  identity so switching documents cancels stale requests.

## Agent node configuration

New Agent nodes use **Auto · Runner’s default**. At dispatch, Desktop prefers official CodeAgent,
then the personal default captured when creating the run, then other available enabled agents.
Turn off agent switching when creating a run to restrict automatic nodes to the personal default.
For an explicit selection, choose **Only use this agent** to restrict that node.

Existing graphs keep their explicit selections as preferences. If a model retires, Desktop tries
a usable default before the first prompt and shows a quiet notice after a switch. Run details show
the actual binding and selection history. The graph, release and personal preferences stay intact.
Other providers may receive project context and apply their own rates.

Once a session is bound, Desktop does not automatically replay a failed workflow prompt. Check access, files and external effects before manually resuming.

The Agent inspector edits the node's executor and model, role, prompt, Skill and MCP bindings,
structured output, interactivity, retry and prompt inactivity. The runtime meaning of each is in
[Workflow runs](workflow-runs.md#agent-nodes); the stored shapes are:

- **Skill bindings**: new selections store the catalog ID in `skills: [{ skillId, enabled }]` and show
  the Skill name and source. Existing bare names and legacy `ns:name` references stay unchanged until
  reselected. Exact IDs never fall back to another source; bare names with multiple candidates
  (including unavailable packages) are ambiguous. A plugin ID `namespace/identifier` resolves only
  when that plugin supplies exactly one Skill. `local:<name>`, written by export, matches only this
  machine's local library (names ignore ASCII case): an unusable local Skill is reported as it is, and
  a missing one is never swapped for a same-named plugin Skill on its own.
  Dependency reports and uninstall checks follow the same resolution rules as launch preflight; only
  enabled references count toward launch warnings.
  If creating a run encounters ambiguous bare-name bindings, the run dialog inspects all enabled
  ambiguities in the target snapshot at once. Choose an available source for each name to rewrite
  all corresponding references, including disabled variants, and publish atomically when the draft
  still matches the current published snapshot (apart from its top-level viewport). If a name has
  no available candidate or an enabled plugin ID resolves to multiple Skills, the editor is required.
  When the second inspection finds no ambiguity, creation retries against the inspected snapshot.
  Opening the editor selects and frames all affected nodes that still exist in the current draft,
  temporarily revealing collapsed iteration regions without editing the draft. The error distinguishes
  a multi-Skill plugin reference from an ambiguous name with no available candidate. When resuming
  an existing run, the selected snapshot is inspected and the editor is opened without automatic
  rewriting or publishing.
  Unavailable Skills block launch. A Skill whose package cannot be read (`unknown`) also prevents
  launch, and the editor and import reports label it as read failed rather than unavailable so the
  recovery is retrying the read instead of rebuilding or re-uploading the package. Unavailable MCPs
  remain informational and do not block launch, but nodes using them fail when reached; check their
  status or configuration.
  Reports check Ora's global library, so import project-local Skills on the Skills page first.
- **Retired local catalog IDs**: existing workflows store the local Skill's catalog UUID. When a
  local Skill was deleted and re-imported before identity continuity existed, or when several
  retired rows exist, the graph can still bind a retired ID while a current same-named local Skill
  is available. Inspection reports these stale bindings across the whole graph (including disabled
  bindings and unconnected standby Agent nodes) together with the current same-named local
  candidate (ASCII case-insensitive). Creating a new run against the current published snapshot
  with no unpublished draft edits automatically rewrites every retired local ID to the current
  local catalog ID (never `local:<name>`), publishes atomically, starts the run, and shows a
  non-blocking toast only when all stale bindings have a unique usable same-named local Skill and
  no bare-name or multi-skill-plugin ambiguity coexists. No draft or publish happens when the
  target is historical, the draft differs from the published snapshot, any same-named local target
  is missing, duplicated, or unavailable, or ambiguity coexists; the error names the local Skill
  instead of its UUID and opens the editor at the affected nodes. When ambiguity coexists, the
  disambiguation dialog is not opened and the editor locates the union of stale-local and
  ambiguity nodes. The editor inspector labels such a binding as `name · local · needs update` and
  updates every node binding the retired ID (enabled or disabled) to the current local Skill in one
  undoable step. When no usable same-named local Skill exists, the usual missing-local import and
  plugin-replacement entries remain available. `workflow_skill_not_found` carries the optional
  `localSkillName` for local references (including retired catalog IDs and `local:<name>`) so
  surfaces never show the raw UUID; exact catalog IDs still never fall back to another Skill.
- **Replacing a missing local Skill**: when available plugin Skills share its name, the import preview,
  the import result and the Agent inspector offer them, preselecting a single candidate. One
  confirmation rewrites every node that binds the Skill, including disabled bindings. Without a
  candidate, all three link to the Skills page to import the local Skill. The preview
  applies it before the workflow is created; the inspector changes only the draft, as one undo step;
  the import result rewrites the draft and publishes a new version in one transaction. The baseline
  comparison ignores the document's top-level `viewport`. In v3 documents, the canvas viewport is
  stored at `graph.viewport` and still participates in the comparison. If the baseline differs, the
  import result leaves the draft unchanged and points to the editor. Other references may stay
  missing; only the chosen plugin Skills must still be available. An open editor saves its pending
  edits first and unloads the draft until the write ends.
- **Local Skill digests**: export records the content digest of each local Skill under the top-level
  `skillDigests`, keyed by its `local:<name>` reference. When the recipient's local Skill has another
  digest, the import preview and the import result say that its content differs from the author's. It
  is only a reminder: the Skill stays `installed` and launch is unaffected. A Skill that cannot be
  digested is left out, the whole field is left out when it would push the file over the 5 MB import
  limit, and the editor does not keep the field once it saves the draft. The digest
  covers the whole Skill directory; its rules live in `ora_utils::directory::digest_directory_content`
  and must not change, or unchanged Skills would look different from older exports.
- **MCP bindings**: `mcps: [{ mcpId, enabled }]`, where `mcpId` is the installed plugin id. Only
  enabled ids form the node Session's allowlist; no selection (including graphs without `mcps`) means
  no MCP servers. The inspector lists installed `kind: "mcp"` plugins; missing plugins stay visible by
  id and can be disabled or removed. Malformed bindings fail executable parsing.
- **Absent config**: a graph is JSON, so an Agent node can carry `"agentConfig": null`; the
  backend imports such a document as-is. `null` means the node declares no executor, role or
  bindings, exactly like an absent field: the editor opens it with the same default a new Agent node
  gets, and the run inspector shows no agent section. Opening the graph never rewrites the `null`
  into a materialized config.
- **Retry**: `agentConfig.retry = { enabled, maxRetries, initialDelaySeconds }`, with `maxRetries`
  0–5 and `initialDelaySeconds` 0–300. Absent or `null` means
  `{ enabled: true, maxRetries: 2, initialDelaySeconds: 10 }`; a present object must be complete.
  The section is hidden for interactive nodes.
- **Prompt inactivity**: `agentConfig.promptInactivity: "timeout" | "wait" | "unbounded"`; `"unbounded"` explicitly disables the silence limit. Absent or `null` means
  `"timeout"`. Opening an old graph never adds the field.
- **Structured output**: an object-rooted JSON Schema edited visually or as raw JSON in a dialog that
  updates the node only on save.

Save, publish, duplicate and import keep these values verbatim, including disabled bindings. Export
writes this machine’s local Skill IDs (including deleted records) as `local:<name>`, because the IDs
differ on every machine, and leaves every other reference and the saved graph unchanged. Bindings of
one node that become the same reference are merged, enabled if either was. The name
does not carry the Skill's content; ship a Skill as a plugin when every recipient needs the same one.
None of them needs a schema-version or database migration, and editing a draft affects later runs
only.

### Interrupted CodeAgent turns

For a non-interactive node with retries enabled and a positive retry limit, Desktop allows the
official CodeAgent to continue once in the same session on the first send of the first attempt.
This grant does not authorize a change of model or billing source. An interactive opening turn
that ends with a confirmed cancellation keeps the session open for user input.

Once the opening prompt of an attempt is sent, an interrupted CodeAgent node does not retry or switch
models, even with retries remaining. It takes the configured failure branch unless the user stopped it.

Inactivity has a separate policy. After a confirmed cancellation, the default policy can resend
the prompt in the same session even when node retries are disabled. Each resend explicitly
disables plugin continuation. After an interruption, check the session, workspace and external
actions before resuming manually to avoid repeating completed work.
