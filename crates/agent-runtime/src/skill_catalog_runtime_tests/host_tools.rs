//! What a session's agent gets from the host's own tools, and when the host hears about its turns.

use super::*;
use crate::host::SessionStore as _;
use crate::{
    Delivery, HostCall, HostCallSink, HostNews, HostToolNames, HostTools, PromptEndCause,
    ServedTools, ToolAccess, TurnOrigin,
};
use agent_client_protocol_schema::v1::{
    McpServer, McpServerHttp, ToolCallStatus, ToolCallUpdateFields,
};
use ora_contracts::PublicError;
use ora_domain::SessionId;
use pretty_assertions::assert_eq;

/// Serves one tool server to every session and writes down what it is told.
#[derive(Clone, Default)]
struct RecordingTools {
    notes: Arc<Mutex<Vec<String>>>,
    /// Reported as soon as the next turn begins, before the agent says anything.
    calls: Arc<Mutex<Vec<HostCall>>>,
    /// Where the calls of the latest turn are reported.
    sink: Arc<Mutex<Option<HostCallSink>>>,
    /// Told with every message as long as there are any.
    news: Arc<Mutex<Vec<String>>>,
}

impl RecordingTools {
    fn note(&self, what: String) {
        self.notes.lock().unwrap().push(what);
    }

    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.notes.lock().unwrap())
    }
}

impl HostTools for RecordingTools {
    async fn servers(
        &self,
        _session: &SessionId,
        workspace: &WorkspaceId,
        delivery: Delivery,
    ) -> Result<ServedTools, RuntimeError> {
        self.note(format!("servers of {workspace} for {delivery:?}"));
        let this = self.clone();
        Ok(ServedTools {
            servers: vec![McpServer::Http(McpServerHttp::new(
                "host-tools",
                "http://127.0.0.1:9/mcp",
            ))],
            access: ToolAccess::until(move || this.note("access over".to_owned())),
        })
    }

    async fn introduction(&self, _session: &SessionId) -> Option<String> {
        self.note("introduction".to_owned());
        Some("The project is elsewhere.".to_owned())
    }

    async fn news(&self, _session: &SessionId, turn: &str) -> Option<HostNews> {
        self.note(format!("news for {turn}"));
        let news = self.news.lock().unwrap().clone();
        let block = |text: &String| {
            let meta = serde_json::from_value(json!({ "host/news": true })).unwrap();
            ContentBlock::Text(TextContent::new(text.clone()).meta(Some(meta)))
        };
        (!news.is_empty()).then(|| HostNews {
            text: news.join(" "),
            recorded: news.iter().map(block).collect(),
        })
    }

    fn turn_began(
        &self,
        _session: &SessionId,
        turn: &str,
        origin: TurnOrigin,
        sink: HostCallSink,
    ) -> Option<HostToolNames> {
        self.note(format!("began: {origin:?}"));
        self.note(turn.to_owned());
        for call in self.calls.lock().unwrap().drain(..) {
            sink.show(call);
        }
        *self.sink.lock().unwrap() = Some(sink);
        Some(HostToolNames {
            names: &["host_read"],
            other_tool_key: "host/other",
        })
    }

    fn turn_ended(&self, _session: &SessionId, turn: &str, cause: Option<PromptEndCause>) {
        self.note(turn.to_owned());
        self.note(format!("ended: {cause:?}"));
    }
}

struct ToolTestHost;

impl AgentRuntimeHost for ToolTestHost {
    type Store = MemorySessionStore;
    type Attach = MockAgentAttach;
    type Setup = ControllableMcpSetup;
    type Skills = DynamicSkillCatalog;
    type Events = RecordedEvents;
    type Directory = FixedDir;
    type Tools = RecordingTools;
}

struct Running {
    manager: AgentRuntimeManager<ToolTestHost>,
    frames: Arc<Mutex<Vec<Value>>>,
    tools: RecordingTools,
    store: MemorySessionStore,
    /// What the agent says during the next turn.
    updates: Arc<Mutex<Vec<Value>>>,
    scheduler: Scheduler,
    directory: TempDir,
}

impl Running {
    async fn start(attach: MockAgentAttach) -> Self {
        ora_logging::initialize_test_clock();
        let directory = TempDir::new().unwrap();
        let frames = Arc::new(Mutex::new(Vec::new()));
        let updates = Arc::<Mutex<Vec<Value>>>::default();
        attach
            .install(
                directory.path(),
                /*provider_prefix*/ "t",
                /*additional_directories_supported*/ false,
                /*legacy_effect_resources*/ false,
                frames.clone(),
                Arc::default(),
                updates.clone(),
                Arc::default(),
            )
            .await;
        let tools = RecordingTools::default();
        let store = MemorySessionStore::default();
        let scheduler = Scheduler::new(chrono_tz::Asia::Shanghai);
        let manager = AgentRuntimeManager::new(AgentRuntimeSetup::<ToolTestHost> {
            redactions: RedactionRegistry::default(),
            attach: Arc::new(attach),
            store: store.clone(),
            directory: FixedDir(directory.path().to_path_buf()),
            session_setup: ControllableMcpSetup::default(),
            host_tools: tools.clone(),
            skill_catalog: DynamicSkillCatalog::default(),
            events: RecordedEvents::default(),
            home_directory: directory.path().to_path_buf(),
            sessions_root: directory.path().join("sessions"),
            scheduler: scheduler.clone(),
        })
        .unwrap();
        manager
            .wait_for_agent(&AgentRef::parse(PLUGIN_ID).unwrap())
            .await
            .unwrap();
        Self {
            manager,
            frames,
            tools,
            store,
            updates,
            scheduler,
            directory,
        }
    }

    async fn session(&self) -> Result<String, RuntimeError> {
        let request = StartSessionRequest {
            workspace_id: "ws-1".into(),
            agent_ref: PLUGIN_ID.into(),
            model: None,
        };
        Ok(self.manager.start_session(request).await?.session.id)
    }

    fn sent(&self, method: &str) -> Vec<Value> {
        let frames = self.frames.lock().unwrap();
        acp_methods(&frames, method).into_iter().cloned().collect()
    }
}

/// Every setup of the agent carries the tools, and every new context of it the introduction.
#[tokio::test]
async fn a_new_context_gets_the_tools_and_hears_about_them_once() {
    let running = Running::start(MockAgentAttach::default()).await;
    let session = running.session().await.unwrap();
    send_prompt(&running.manager, &session, "first").await;
    send_prompt(&running.manager, &session, "second").await;
    running
        .manager
        .stop_session(StopSessionRequest {
            session_id: session.clone(),
        })
        .await
        .unwrap();
    send_prompt(&running.manager, &session, "after a restart").await;

    let served: Vec<_> = ["session/new", "session/load"]
        .into_iter()
        .flat_map(|method| running.sent(method))
        .map(|frame| frame["params"]["mcpServers"][0]["name"].clone())
        .collect();
    assert_eq!(served, ["host-tools", "host-tools"]);
    let prompts: Vec<_> = running
        .sent("session/prompt")
        .iter()
        .map(prompt_texts)
        .collect();
    let introduction = "The project is elsewhere.".to_owned();
    assert_eq!(
        prompts,
        [
            vec!["first".to_owned(), introduction.clone()],
            vec!["second".to_owned()],
            vec!["after a restart".to_owned(), introduction.clone()],
        ]
    );
    let sessions = running.directory.path().join("sessions");
    let history = ora_history::history_path(&sessions, &session).unwrap();
    let history = std::fs::read_to_string(history).unwrap();
    assert!(
        history.contains("after a restart") && !history.contains(&introduction),
        "what only the agent is told stays out of the conversation"
    );
    running.scheduler.shutdown().await;
}

/// An agent that calls the session by the beginning of the message does not show Ora's text there,
/// and a title it makes up later still wins.
#[tokio::test]
async fn a_session_is_called_by_the_words_of_the_user() {
    let running = Running::start(MockAgentAttach::default()).await;
    let session = running.session().await.unwrap();
    let mut titles = Vec::new();
    for reported in ["The project is…", "Shop repair"] {
        let title = json!({ "sessionUpdate": "session_info_update", "title": reported });
        running.updates.lock().unwrap().push(title);
        send_prompt(&running.manager, &session, "repair\nthe shop").await;
        let stored = running
            .store
            .find_session(&SessionId::new(&session))
            .unwrap()
            .unwrap();
        titles.push(stored.title.unwrap().as_str().to_owned());
    }
    assert_eq!(titles, ["repair the shop", "Shop repair"]);
    running.scheduler.shutdown().await;
}

/// A turn has one name from before it is sent until it is over.
#[tokio::test]
async fn the_host_hears_when_a_turn_begins_and_ends() {
    let running = Running::start(MockAgentAttach::default()).await;
    let session = running.session().await.unwrap();
    running.tools.take();
    send_prompt(&running.manager, &session, "go").await;
    // The actor reports the end after the stream has told the caller.
    running
        .manager
        .stop_session(StopSessionRequest {
            session_id: session,
        })
        .await
        .unwrap();
    let noted = running.tools.take();
    let turn = noted[1].clone();
    assert_eq!(
        noted,
        [
            "began: Message",
            &turn,
            "introduction",
            &format!("news for {turn}"),
            &turn,
            "ended: Some(Settled)",
            "access over",
        ]
    );
    running.scheduler.shutdown().await;
}

/// An agent may use the tools from its setup until it is gone, and the next one gets its own access.
#[tokio::test]
async fn access_ends_with_the_agent() {
    let running = Running::start(MockAgentAttach::default()).await;
    let session = running.session().await.unwrap();
    let new_agent = "servers of ws-1 for NewAgent";
    assert_eq!(running.tools.take(), [new_agent]);
    let stop = || StopSessionRequest {
        session_id: session.clone(),
    };
    running.manager.stop_session(stop()).await.unwrap();
    assert_eq!(running.tools.take(), ["access over"]);
    send_prompt(&running.manager, &session, "after a restart").await;
    let noted = running.tools.take();
    assert_eq!(noted[0], new_agent);
    assert!(!noted.contains(&"access over".to_owned()), "{noted:?}");
    running.scheduler.shutdown().await;
}

/// Without the tools the agent would do its work on the wrong computer.
#[tokio::test]
async fn an_agent_that_cannot_use_the_tools_is_refused() {
    let attach = MockAgentAttach::default();
    attach
        .controls
        .without_http_mcp
        .store(true, Ordering::Release);
    let running = Running::start(attach).await;
    let error = running.session().await.unwrap_err();
    assert!(matches!(
        error.public_error(),
        PublicError::RemoteToolsUnsupported(_)
    ));
    assert_eq!(running.sent("session/new"), Vec::<Value>::new());
    running.scheduler.shutdown().await;
}

/// The host's facts make one card with the agent's messages about the same call, live and on
/// record, and calls of other tools are told apart from it.
#[tokio::test]
async fn the_facts_of_the_host_replace_the_words_of_the_agent() {
    let running = Running::start(MockAgentAttach::default()).await;
    let session = running.session().await.unwrap();
    running.tools.calls.lock().unwrap().push(HostCall {
        id: "call-1".into(),
        named_by_agent: true,
        fields: ToolCallUpdateFields::new()
            .title("/srv/a.txt".to_owned())
            .status(ToolCallStatus::Completed),
        meta: serde_json::from_value(json!({ "host/call": 1 })).unwrap(),
        outlives_turn: false,
    });
    let words = |id: &str, title: &str| {
        [
            json!({ "sessionUpdate": "tool_call", "toolCallId": id, "title": title }),
            json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": id,
                "status": "completed",
                "rawOutput": format!("output of {id}"),
            }),
        ]
    };
    running
        .updates
        .lock()
        .unwrap()
        .extend([words("call-1", "host_read"), words("call-2", "glob")].concat());
    send_prompt(&running.manager, &session, "go").await;

    let sessions = running.directory.path().join("sessions");
    let path = ora_history::history_path(&sessions, &session).unwrap();
    let history = std::fs::read_to_string(path).unwrap();
    // The last line about a call is its settled state.
    let card = |id: &str| -> Value {
        history
            .lines()
            .filter(|line| line.contains(&format!("\"toolCallId\":\"{id}\"")))
            .map(|line| find_card(&serde_json::from_str(line).unwrap()).unwrap())
            .next_back()
            .unwrap()
    };
    let facts = |card: Value| [card["title"].clone(), card["_meta"].clone()];
    assert_eq!(
        facts(card("call-1")),
        [json!("/srv/a.txt"), json!({ "host/call": 1 })]
    );
    assert_eq!(
        facts(card("call-2")),
        [json!("glob"), json!({ "host/other": true })]
    );
    assert!(!history.contains("output of call-1"));
    running.scheduler.shutdown().await;
}

/// A call may go on after its turn. The conversation gets its end, whenever that comes, while
/// another call without an end counts as done.
#[tokio::test]
async fn a_call_that_outlives_its_turn_is_recorded_to_its_end() {
    let running = Running::start(MockAgentAttach::default()).await;
    let session = running.session().await.unwrap();
    let call = |id: &str, status, outlives_turn| HostCall {
        id: id.to_owned().into(),
        named_by_agent: true,
        fields: ToolCallUpdateFields::new()
            .title(id.to_owned())
            .status(status),
        meta: serde_json::from_value(json!({ "host/call": status })).unwrap(),
        outlives_turn,
    };
    running.tools.calls.lock().unwrap().extend([
        call("early", ToolCallStatus::InProgress, true),
        call("later", ToolCallStatus::InProgress, true),
        call("other", ToolCallStatus::InProgress, false),
    ]);
    send_prompt(&running.manager, &session, "go").await;
    let sessions = running.directory.path().join("sessions");
    let path = ora_history::history_path(&sessions, &session).unwrap();
    // The last line about a call is what is known of it.
    let states = || -> Vec<Value> {
        let history = std::fs::read_to_string(&path).unwrap();
        ["early", "later", "other"]
            .iter()
            .map(|id| {
                let line = history
                    .lines()
                    .rfind(|line| line.contains(&format!("\"toolCallId\":\"{id}\"")));
                find_card(&serde_json::from_str(line.unwrap()).unwrap()).unwrap()["status"].clone()
            })
            .collect()
    };
    assert_eq!(states(), ["in_progress", "in_progress", "completed"]);

    let sink = running.tools.sink.lock().unwrap().clone().unwrap();
    sink.show(call("early", ToolCallStatus::Completed, false));
    sink.show(call("other", ToolCallStatus::Failed, false));
    tokio::time::timeout(Duration::from_secs(10), async {
        while states()[0] != "completed" {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    send_prompt(&running.manager, &session, "and now").await;
    sink.show(call("later", ToolCallStatus::Failed, false));
    send_prompt(&running.manager, &session, "bye").await;
    assert_eq!(states(), ["completed", "failed", "completed"]);
    running.scheduler.shutdown().await;
}

/// News go with a message and into the conversation, apart from the words of the user.
#[tokio::test]
async fn news_are_sent_and_kept_apart_from_the_message() {
    let running = Running::start(MockAgentAttach::default()).await;
    let session = running.session().await.unwrap();
    send_prompt(&running.manager, &session, "first").await;
    let news = ["one ended".to_owned(), "two runs".to_owned()];
    running.tools.news.lock().unwrap().extend(news.clone());
    send_prompt(&running.manager, &session, "second").await;
    send_prompt(&running.manager, &session, "/compact").await;

    // The host begins a turn itself, which is refused once nobody wants it any more.
    let id = SessionId::new(&session);
    let refused = running
        .manager
        .continue_session(&id, || Err(crate::support::session_busy()))
        .await;
    assert!(refused.is_err());
    let mut turn = running
        .manager
        .continue_session(&id, || Ok(()))
        .await
        .unwrap();
    let mut shown = Vec::new();
    while let Some(event) = turn.recv().await {
        if let PromptSessionEvent::SessionUpdate {
            update: SessionUpdate::UserMessageChunk(chunk),
            ..
        } = event.unwrap()
        {
            shown.push(serde_json::to_value(chunk.content).unwrap()["text"].clone());
        }
    }
    assert_eq!(shown, news);

    let prompts = running.sent("session/prompt");
    let together = news.join(" ");
    assert_eq!(
        prompts[1..].iter().map(prompt_texts).collect::<Vec<_>>(),
        [
            vec![together.clone(), "second".to_owned()],
            vec!["/compact".to_owned(), together.clone()],
            vec![together.clone()],
        ]
    );
    let sessions = running.directory.path().join("sessions");
    let path = ora_history::history_path(&sessions, &session).unwrap();
    let history = std::fs::read_to_string(path).unwrap();
    assert_eq!(history.matches("host/news").count(), 6);
    // Each turn has a number of its own, which the news share with the message they came with.
    let numbers = user_message_numbers(&history);
    let turns = numbers
        .chunk_by(|one, other| one == other)
        .collect::<Vec<_>>();
    assert_eq!(
        turns.iter().map(|turn| turn.len()).collect::<Vec<_>>(),
        [1, 3, 3, 2]
    );
    assert!(turns.iter().all(|turn| turn[0].is_some()));
    assert!(!history.contains(&together));
    let began: Vec<_> = running.tools.take();
    let by_host = began.iter().filter(|note| *note == "began: Host");
    assert_eq!(by_host.count(), 1);
    running.scheduler.shutdown().await;
}

/// Whoever sent a message recognizes it in the record.
#[tokio::test]
async fn a_message_is_recorded_under_the_number_it_was_sent_with() {
    let running = Running::start(MockAgentAttach::default()).await;
    let session = running.session().await.unwrap();
    let mut turn = running
        .manager
        .prompt_session(PromptSessionRequest {
            session_id: session.clone(),
            prompt: vec![ContentBlock::Text(TextContent::new("first"))],
            message_id: Some("mine".to_owned()),
            queued: false,
            managed_intent_id: None,
            record_prompt: None,
            selected_skills: Vec::new(),
            model: None,
        })
        .await
        .unwrap();
    while turn.recv().await.is_some() {}
    let sessions = running.directory.path().join("sessions");
    let path = ora_history::history_path(&sessions, &session).unwrap();
    let history = std::fs::read_to_string(path).unwrap();
    assert_eq!(user_message_numbers(&history), [Some("mine".to_owned())]);
    running.scheduler.shutdown().await;
}

/// The number on every recorded block of a user turn.
fn user_message_numbers(history: &str) -> Vec<Option<String>> {
    fn find(value: &Value) -> Option<&Value> {
        match value {
            Value::Object(fields)
                if fields.get("sessionUpdate") == Some(&json!("user_message_chunk")) =>
            {
                Some(value)
            }
            Value::Object(fields) => fields.values().find_map(find),
            _ => None,
        }
    }
    history
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter_map(|line| find(&line).map(|chunk| chunk["messageId"].as_str().map(str::to_owned)))
        .collect()
}

/// A turn of the host without anything to tell would only confuse the agent.
#[tokio::test]
async fn a_turn_of_the_host_needs_news() {
    let running = Running::start(MockAgentAttach::default()).await;
    let session = running.session().await.unwrap();
    let id = SessionId::new(&session);
    let mut turn = running
        .manager
        .continue_session(&id, || Ok(()))
        .await
        .unwrap();
    let mut failed = false;
    while let Some(event) = turn.recv().await {
        failed |= event.is_err();
    }
    assert!(failed);
    assert_eq!(running.sent("session/prompt"), Vec::<Value>::new());
    send_prompt(&running.manager, &session, "still works").await;
    running.scheduler.shutdown().await;
}

/// The object with the call's number, wherever the record puts it.
fn find_card(value: &Value) -> Option<Value> {
    match value {
        Value::Object(fields) if fields.contains_key("toolCallId") => Some(value.clone()),
        Value::Object(fields) => fields.values().find_map(find_card),
        Value::Array(items) => items.iter().find_map(find_card),
        _ => None,
    }
}
