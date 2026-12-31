INSERT INTO projects(id,name,created_at,updated_at,is_deleted)
SELECT id,name,created_at,updated_at,is_deleted FROM legacy_task_projects;
INSERT INTO workspace_locations(id,location_kind,locator_json,created_at,updated_at)
SELECT id,'local_filesystem',json_object('path',root_path),created_at,updated_at FROM legacy_task_projects;
-- The old checkout directory and history header both used the task UUID.
INSERT INTO workspaces(id,project_id,workspace_kind,location_id,lifecycle,created_at,updated_at,is_deleted)
SELECT id,id,'main',id,'active',created_at,updated_at,is_deleted FROM legacy_task_projects
UNION ALL
SELECT id,project_id,'isolated',id,'active',created_at,updated_at,is_deleted FROM legacy_task_tasks WHERE worktree_id IS NOT NULL;
INSERT INTO workspace_provisioning(workspace_id,provisioner_kind,state,created_at,updated_at)
SELECT id,'local_git','ready',created_at,updated_at FROM workspaces;
INSERT INTO worktrees(workspace_id,branch_name,base_commit_id,created_at,updated_at,is_deleted)
SELECT t.id,w.branch_name,nullif(w.base_commit_id,''),w.created_at,w.updated_at,w.is_deleted
FROM legacy_task_tasks t JOIN legacy_task_worktrees w ON t.worktree_id=w.id;
INSERT INTO tasks(id,workspace_id,title,created_at,updated_at,is_deleted)
SELECT id,id,title,created_at,updated_at,is_deleted FROM legacy_task_tasks WHERE worktree_id IS NOT NULL;
INSERT INTO sessions(id,workspace_id,title,agent_cli,agent_session_id,history_degraded_reason,status,created_at,updated_at,is_deleted)
SELECT s.id,CASE WHEN t.worktree_id IS NULL THEN t.project_id ELSE t.id END,coalesce(s.title,t.title),
       legacy_provider(s.agent_cli),s.agent_session_id,s.history_degraded_reason,s.status,s.created_at,s.updated_at,s.is_deleted
FROM legacy_task_sessions s JOIN legacy_task_tasks t ON s.task_id=t.id;
INSERT INTO agents(id,name,description,content,created_at,updated_at,is_deleted)
SELECT id,name,description,content,created_at,updated_at,is_deleted FROM legacy_task_agents;
INSERT INTO skills(id,name,description,created_at,updated_at,is_deleted)
SELECT id,name,description,created_at,updated_at,is_deleted FROM legacy_task_skills;
INSERT INTO workflows(id,name,published_snapshot_id,created_at,updated_at,is_deleted)
SELECT id,import_name,published_snapshot_id,created_at,updated_at,is_deleted FROM legacy_task_workflows
JOIN legacy_import_names USING(id);
INSERT INTO workflow_snapshots(id,workflow_id,version,graph,created_at,updated_at,is_deleted)
SELECT id,workflow_id,version,graph,created_at,updated_at,is_deleted FROM legacy_task_workflow_snapshots;
INSERT INTO workflow_runs(id,workspace_id,workflow_id,snapshot_id,name,run_status,state,input,output,error,payload,started_at,finished_at,created_at,updated_at,is_deleted)
SELECT r.id,CASE WHEN t.worktree_id IS NULL THEN t.project_id ELSE t.id END,r.workflow_id,r.snapshot_id,t.title,
       r.run_status,r.state,r.input,r.output,r.error,r.payload,r.started_at,r.finished_at,r.created_at,r.updated_at,r.is_deleted
FROM legacy_task_workflow_runs r JOIN legacy_task_tasks t ON t.workflow_run_id=r.id;
INSERT INTO workflow_node_runs(id,run_id,node_id,node_type,session_id,status,input,output,error,payload,started_at,finished_at,created_at,updated_at,is_deleted)
SELECT id,run_id,node_id,node_type,session_id,status,input,output,error,payload,started_at,finished_at,created_at,updated_at,is_deleted
FROM legacy_task_workflow_node_runs;
